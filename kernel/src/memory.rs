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

//! Takes over the memory of the computer: hands out what is free, and replaces the page
//! tables of the loader with the kernel's own.

use core::ops::Range;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};

use alisio_abi::boot::{BootInfo, DIRECT_MAP_BASE, FRAMEBUFFER_BASE, MemoryRegion, PAGE_SIZE, ram_ranges};
use alisio_arch::cpu;
use alisio_heap::PageSource;
use alisio_kcore::accounts::PageOwners;
use alisio_kcore::cpu::{Cpu, Feature};
use alisio_kcore::memory::{usable_bytes, without};
use alisio_kcore::page_allocator::{LOWEST, Layout, PageAllocator};
use alisio_kcore::page_users::PageUsers;
use alisio_paging::{Access, Caching, FrameSource, MapError, PageTables, find, for_each_table};

use crate::accounts::{self, AccountId, Resource};
use crate::console::println;
use crate::lock::Lock;
use crate::once::Once;
use crate::space;
use crate::stack::Stacks;

const DATA: Access = Access { user: false, writable: true, executable: false, caching: Caching::Normal };
const CONSTANTS: Access = Access { writable: false, ..DATA };
const CODE: Access = Access { executable: true, ..CONSTANTS };
const SCREEN: Access = Access { caching: Caching::WriteCombining, ..DATA };
const REGISTERS: Access = Access { caching: Caching::Uncached, ..DATA };

/// All the memory that is free. `None` until [`take_over`].
pub static PAGES: Lock<Option<PageAllocator<'static>>> = Lock::new(None);

/// Who has the pages of the memory of programs. The others have a single use.
static USERS: Once<PageUsers> = Once::new();

pub fn page_users() -> &'static PageUsers<'static> {
    USERS.get().expect("it is ready before there are programs")
}

/// Who each block of pages is charged to. For those that are free, it says that it is the kernel.
static OWNERS: Once<PageOwners> = Once::new();

/// Of the block that the kernel sees there.
pub fn owner_of(block: NonNull<u8>) -> AccountId {
    let address = block.as_ptr() as u64 - DIRECT_MAP_BASE;
    OWNERS.get().map_or(AccountId::KERNEL, |owners| owners.of(address))
}

/// A block of pages for somebody. It has to be charged apart.
fn allocate(pages: &mut PageAllocator, order: usize, owner: AccountId) -> Option<u64> {
    let block = pages.allocate(order)?;
    if owner != AccountId::KERNEL {
        OWNERS.get().expect("nobody else has an account before").set(block, owner);
    }
    Some(block)
}

/// Gives it back, whoever has it.
fn free(pages: &mut PageAllocator, block: u64, order: usize) {
    if let Some(owners) = OWNERS.get()
        && owners.of(block) != AccountId::KERNEL
    {
        accounts::give_back(owners.of(block), Resource::Pages, 1 << order);
        owners.set(block, AccountId::KERNEL);
    }
    pages.free(block, order).expect("memory freed twice");
}

/// Physical address of the kernel's own page tables. Programs have others.
static ROOT: AtomicU64 = AtomicU64::new(0);

pub fn kernel_root() -> u64 {
    ROOT.load(Ordering::Relaxed)
}

/// How much RAM the firmware left for the system, in bytes, whoever has it now.
static ALL: AtomicU64 = AtomicU64::new(0);

pub fn all() -> u64 {
    ALL.load(Ordering::Relaxed)
}

/// What nobody uses now, in bytes. Programs cannot have all of it: see [`ONLY_FOR_KERNEL`].
pub fn free_now() -> u64 {
    PAGES.lock().as_ref().map_or(0, |pages| pages.free_pages() * PAGE_SIZE)
}

/// # Safety
/// Only once, on the boot stack. `info` and `regions` must be what the loader left, already
/// checked, and nothing else may be using the memory they call usable.
pub unsafe fn take_over(info: &BootInfo, regions: &[MemoryRegion], processor: &Cpu) {
    ALL.store(usable_bytes(regions).expect("somebody has checked them"), Ordering::Relaxed);
    // SAFETY: promised by the caller.
    let mut pages = unsafe { free_memory(regions) };
    let before = pages.free_pages();
    let root = build_tables(info, regions, &mut pages, processor).expect("the kernel must fit in memory");
    let ours = before - pages.free_pages();

    let old_root = cpu::page_tables();
    // SAFETY: `build_tables` has mapped the kernel, its stacks, RAM and the screen where they
    // already were. The loader left global pages disabled.
    unsafe { cpu::use_page_tables(root) };
    ROOT.store(root, Ordering::Relaxed);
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

/// Pages that programs cannot have, so that the kernel can always go on: the parts of it that
/// cannot do without memory stop the system.
pub const ONLY_FOR_KERNEL: u64 = 4 * 1024 * 1024 / PAGE_SIZE;

/// Pages that are still free, but that some [`Room`] has. It only grows with [`PAGES`] locked.
static PROMISED: AtomicU64 = AtomicU64::new(0);

fn has_room(pages: &PageAllocator, wanted: u64) -> bool {
    let kept = ONLY_FOR_KERNEL + PROMISED.load(Ordering::Relaxed);
    pages.free_pages().checked_sub(kept).is_some_and(|free| free >= wanted)
}

/// A promise that some pages will be there. Whatever is done for a program has one before it uses
/// any memory: if everybody checked what is free and then took it, together they could leave
/// nothing for the kernel. It is charged to the current account, so nobody goes over their limit either.
pub struct Room {
    account: AccountId,
    count: u64,
}

#[cfg(feature = "qemu")]
pub fn promised() -> u64 {
    PROMISED.load(Ordering::Relaxed)
}

impl Room {
    /// The most that a call needs for small things: the stack of a thread or a few page tables, two lists
    /// of up to 32 KiB, and four new blocks of the heap. [`KernelPages`] looks after larger ones.
    pub const SMALL: u64 = 40;

    /// `None` if that is more than what the account can have, or if it would leave the kernel without
    /// what is only for it.
    pub fn new(count: u64) -> Option<Self> {
        let account = accounts::current();
        accounts::try_charge(account, Resource::Pages, count).ok()?;
        let pages = PAGES.lock();
        let has_room = pages.as_ref().is_some_and(|pages| has_room(pages, count));
        if has_room {
            PROMISED.fetch_add(count, Ordering::Relaxed);
        }
        drop(pages);
        if !has_room {
            accounts::give_back(account, Resource::Pages, count);
        }
        has_room.then(|| Self { account, count })
    }

    /// One of the pages, empty. There are always as many as were promised.
    pub fn take_page(&mut self) -> u64 {
        let page = self.take();
        // SAFETY: it is RAM, in the direct map, and it has just been given to us.
        unsafe { direct_map(page).cast::<u8>().write_bytes(0, PAGE_SIZE as usize) };
        page
    }

    /// The same, with what there is in another page of a program.
    pub fn take_copy(&mut self, of: u64) -> u64 {
        let page = self.take();
        // SAFETY: as above, and the other one is not free. Somebody may be writing there: nothing
        // depends on what this reads.
        unsafe { direct_map(page).copy_from_nonoverlapping(direct_map(of), PAGE_SIZE as usize / 8) };
        page
    }

    /// With whatever it had.
    fn take(&mut self) -> u64 {
        self.count = self.count.checked_sub(1).expect("more pages than were promised");
        let mut pages = PAGES.lock();
        // It has already been charged.
        let page =
            pages.as_mut().and_then(|pages| allocate(pages, 0, self.account)).expect("it was promised");
        PROMISED.fetch_sub(1, Ordering::Relaxed);
        page
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        PROMISED.fetch_sub(self.count, Ordering::Relaxed);
        accounts::give_back(self.account, Resource::Pages, self.count);
    }
}

/// An empty page for the tables of a device. The current account pays for it, and has a [`Room`] unless the
/// system is still starting.
pub fn take_page() -> Option<u64> {
    let owner = accounts::current();
    let page = allocate(PAGES.lock().as_mut()?, 0, owner)?;
    accounts::charge(owner, Resource::Pages, 1);
    // SAFETY: it is RAM, in the direct map, and it has just been given to us.
    unsafe { direct_map(page).cast::<u8>().write_bytes(0, PAGE_SIZE as usize) };
    Some(page)
}

/// Gives back a page from [`Room::take_page`] or [`take_page`], or a page table.
pub fn free_page(page: u64) {
    free(PAGES.lock().as_mut().expect("it came from there"), page, 0);
}

type Change<'a> = &'a mut PageTables<Frames<'a, 'static>>;

/// Runs `change` on the kernel's own tables, which are the same for all the CPUs. It may add to
/// them, because no CPU remembers that something was missing. If it removes something, the CPUs still
/// remember it.
fn with_tables(change: impl FnOnce(Change) -> Result<(), MapError>) -> Result<(), MapError> {
    // SAFETY: only whoever holds the lock changes them.
    accounts::under(AccountId::KERNEL, || unsafe { change_tables(kernel_root(), change) })
}

/// If more tables are needed, the current account pays for them.
///
/// # Safety
/// `root` must be the root of valid tables that nobody else is changing, unless they are the
/// kernel's own. The rest is as in [`with_tables`].
pub unsafe fn change_tables(
    root: u64,
    change: impl FnOnce(Change) -> Result<(), MapError>,
) -> Result<(), MapError> {
    let owner = accounts::current();
    let mut pages = PAGES.lock();
    let frames = Frames { pages: pages.as_mut().ok_or(MapError::OutOfMemory)?, owner };
    // SAFETY: promised by the caller. The lock protects the kernel's own.
    change(&mut unsafe { PageTables::open(root, frames, false) })
}

/// Allows several roots to share what the kernel uses: nothing more will be added to its root,
/// only to what hangs from it.
pub fn share_kernel() -> Result<(), MapError> {
    with_tables(|tables| tables.reserve(HALF as u64..2 * HALF as u64))
}

/// Entries of the root for each half of the addresses. The upper one is the kernel's.
pub const HALF: usize = 256;

/// Makes `size` bytes of registers of a device accessible, for good. They get the address
/// that they would have if they were RAM, so nothing else can have it.
pub fn map_device(address: u64, size: u64) -> Result<*mut u32, MapError> {
    let start = address / PAGE_SIZE * PAGE_SIZE;
    let len = (address + size - start).next_multiple_of(PAGE_SIZE);
    with_tables(|tables| tables.map(DIRECT_MAP_BASE + start, start, len, REGISTERS))?;
    Ok(direct_map(address).cast())
}

/// Whether the kernel has something at a physical address: RAM, or the registers of [`map_device`].
pub fn is_mapped(address: u64) -> bool {
    // SAFETY: nobody frees the kernel's tables, and this part of them only grows.
    unsafe { find(kernel_root(), direct_map, DIRECT_MAP_BASE + address) }.is_some()
}

/// Puts memory where a stack goes. Its size must be a power of 2, and a single table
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

/// Takes away what [`map_stack`] put in those places. It waits for other CPUs, so nothing can be locked.
/// Nothing can be using them.
pub fn unmap_stacks<const N: usize>(stacks: [Range<u64>; N]) {
    let blocks = stacks.map(|stack| {
        let size = stack.end - stack.start;
        // SAFETY: nobody frees the kernel's tables, and nobody else changes this part of them.
        let first = unsafe { find(kernel_root(), direct_map, stack.start) }.expect("it is mapped");
        with_tables(|tables| tables.unmap(stack.start, size)).expect("there are only small pages");
        (first.phys, (size / PAGE_SIZE).ilog2() as usize)
    });
    space::make_cpus_forget(|_| true);
    let mut pages = PAGES.lock();
    let pages = pages.as_mut().expect("they came from there");
    for (block, order) in blocks {
        pages.free(block, order).expect("nobody uses it");
    }
}

/// Prepares page tables for a CPU that is starting: everything that the kernel sees, and also
/// the page at `code`, executable, at its own physical address.
///
/// # Safety
/// `root` must be a page of RAM for this use only. The tables must not be used after
/// [`unmap_startup`], or after the kernel changes its own.
pub unsafe fn map_startup(root: u64, code: u64) -> Result<(), MapError> {
    let mut pages = PAGES.lock();
    let pages = pages.as_mut().ok_or(MapError::OutOfMemory)?;
    let frames = Frames { pages, owner: AccountId::KERNEL };
    let ours = direct_map(kernel_root());
    // SAFETY: the page is for this use, and an empty table is valid.
    unsafe {
        let table = direct_map(root);
        table.write_bytes(0, 2 * HALF);
        table.add(HALF).copy_from_nonoverlapping(ours.add(HALF), HALF);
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
        direct_map(root).add(HALF).write_bytes(0, HALF);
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
    let (address, count) = layout.users();
    // SAFETY: as above, in another part of it. Zeros are valid counts.
    let users = unsafe {
        let start: *mut AtomicU32 = direct_map(address).cast();
        start.write_bytes(0, count);
        core::slice::from_raw_parts(start, count)
    };
    USERS.set(PageUsers(users));
    let (address, count) = layout.owners();
    // SAFETY: the same, in another part.
    let owners = unsafe {
        let start: *mut AtomicU16 = direct_map(address).cast();
        start.write_bytes(0, count);
        core::slice::from_raw_parts(start, count)
    };
    OWNERS.set(PageOwners(owners));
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
    let mut tables =
        PageTables::new(Frames { pages, owner: AccountId::KERNEL }, processor.has(Feature::HugePages))?;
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
    static __entry_start: u8;
    static __entry_end: u8;
    static __rodata_start: u8;
    static __data_start: u8;
    static __data_end: u8;
}

fn address_of(symbol: *const u8) -> u64 {
    symbol as u64
}

/// The code that runs with the page tables of programs.
pub fn entry_points() -> Range<u64> {
    address_of(&raw const __entry_start)..address_of(&raw const __entry_end)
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

/// [`PAGES`], as the heap of an account needs them.
pub struct KernelPages {
    owner: AccountId,
}

impl KernelPages {
    pub const fn of(owner: AccountId) -> Self {
        Self { owner }
    }
}

/// Blocks of up to 32 KiB can use what is only for the kernel.
const LARGEST_NEEDED: usize = 3;

// SAFETY: the allocator hands out each block of RAM once, aligned to its size, and all of
// them are in the direct map.
unsafe impl PageSource for KernelPages {
    fn allocate(&mut self, order: usize) -> Option<NonNull<u8>> {
        // What needs so much is a list that depends on programs. Whoever asks for it can go on
        // without it, unlike with smaller blocks.
        let is_needed = order <= LARGEST_NEEDED;
        let count = 1 << order;
        match is_needed {
            true => accounts::charge(self.owner, Resource::Pages, count),
            false => accounts::try_charge(self.owner, Resource::Pages, count).ok()?,
        }
        let mut pages = PAGES.lock();
        let pages = pages.as_mut().filter(|pages| is_needed || has_room(pages, count));
        let block = pages.and_then(|pages| allocate(pages, order, self.owner));
        if block.is_none() {
            accounts::give_back(self.owner, Resource::Pages, count);
        }
        NonNull::new(direct_map(block?).cast())
    }

    unsafe fn free(&mut self, block: NonNull<u8>, order: usize) {
        let address = block.as_ptr() as u64 - DIRECT_MAP_BASE;
        if let Some(pages) = &mut *PAGES.lock() {
            free(pages, address, order);
        }
    }
}

pub struct Frames<'a, 'b> {
    pages: &'a mut PageAllocator<'b>,
    owner: AccountId,
}

// SAFETY: the allocator hands out each page of RAM once, aligned, and here it is zeroed. All
// of them are in the direct map, both the loader's and ours.
unsafe impl FrameSource for Frames<'_, '_> {
    fn zeroed_frame(&mut self) -> Option<u64> {
        let frame = allocate(self.pages, 0, self.owner)?;
        // Whoever asked for it had a `Room`.
        accounts::charge(self.owner, Resource::Pages, 1);
        // SAFETY: as above.
        unsafe { direct_map(frame).cast::<u8>().write_bytes(0, PAGE_SIZE as usize) };
        Some(frame)
    }

    fn pointer(&self, frame: u64) -> *mut u64 {
        direct_map(frame)
    }
}
