//! Builds 4-level page tables, for the loader and for the kernel.
//!
//! Formats from Intel SDM vol. 3A (253668-093), section 5.5 "4-Level Paging and 5-Level Paging".
#![cfg_attr(not(test), no_std)]

use alisio_abi::boot::PAGE_SIZE;

pub const LARGE_PAGE_SIZE: u64 = 2 * 1024 * 1024;
pub const HUGE_PAGE_SIZE: u64 = 1024 * 1024 * 1024;

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
/// Position of the number that selects an entry of the page attribute table: bits 3 and 4,
/// PWT and PCD (table 14-11).
const CACHING_SHIFT: u32 = 3;
const LARGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub writable: bool,
    pub executable: bool,
    pub caching: Caching,
}

/// Entries of the page attribute table that `alisio_abi::boot` describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caching {
    /// For RAM.
    Normal = 0,
    /// For framebuffers.
    WriteCombining = 1,
    /// For the registers of devices: every access reaches them, once and in order.
    Uncached = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    OutOfMemory,
    /// Something else is already mapped there.
    Conflict,
    Unaligned,
}

/// Hands out physical memory for page tables.
///
/// # Safety
/// Every returned address must be a page-aligned, zeroed, exclusively owned 4 KiB
/// frame, and `pointer` must give access to all of it.
pub unsafe trait FrameSource {
    /// Physical address of a new frame.
    fn zeroed_frame(&mut self) -> Option<u64>;

    /// Where the frame at a physical address can be read and written.
    fn pointer(&self, frame: u64) -> *mut u64;
}

#[derive(Debug)]
pub struct PageTables<F> {
    root: u64,
    frames: F,
    huge_pages: bool,
}

impl<F: FrameSource> PageTables<F> {
    /// `huge_pages`: whether the CPU has 1 GiB pages.
    pub fn new(mut frames: F, huge_pages: bool) -> Result<Self, MapError> {
        let root = frames.zeroed_frame().ok_or(MapError::OutOfMemory)?;
        Ok(Self { root, frames, huge_pages })
    }

    /// Tables that already exist, to add to them. The CPU may be using them: it does not
    /// remember that something was missing (5.10.4.3).
    ///
    /// # Safety
    /// `root` must be the root of valid tables that `frames` gives access to, and nobody else
    /// may be changing them.
    pub unsafe fn open(root: u64, frames: F, huge_pages: bool) -> Self {
        Self { root, frames, huge_pages }
    }

    /// Physical address for CR3.
    pub fn root(&self) -> u64 {
        self.root
    }

    /// Maps `[phys, phys + size)` at `virt`, with the largest pages that alignment allows.
    pub fn map(&mut self, virt: u64, phys: u64, size: u64, access: Access) -> Result<(), MapError> {
        if !(virt | phys | size).is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Unaligned);
        }
        let mut done = 0;
        while done < size {
            let (v, p) = (virt + done, phys + done);
            let fits = |page: u64| (v | p).is_multiple_of(page) && size - done >= page;
            let page = match () {
                () if self.huge_pages && fits(HUGE_PAGE_SIZE) => HUGE_PAGE_SIZE,
                () if fits(LARGE_PAGE_SIZE) => LARGE_PAGE_SIZE,
                () => PAGE_SIZE,
            };
            self.map_page(v, p, page, access)?;
            done += page;
        }
        Ok(())
    }

    /// `size`: 4 KiB, 2 MiB or 1 GiB.
    fn map_page(&mut self, virt: u64, phys: u64, size: u64, access: Access) -> Result<(), MapError> {
        let last = size.trailing_zeros();
        let mut table = self.root;
        for shift in [39, 30, 21].into_iter().filter(|shift| *shift > last) {
            table = self.next_table(table, virt >> shift)?;
        }
        let mut entry = phys | PRESENT | (access.caching as u64) << CACHING_SHIFT;
        if access.writable {
            entry |= WRITABLE;
        }
        if !access.executable {
            entry |= NO_EXECUTE;
        }
        if size > PAGE_SIZE {
            entry |= LARGE;
        }
        let slot = self.slot(table, virt >> last);
        // SAFETY: `slot` points into a table owned by `self`.
        unsafe {
            if *slot & PRESENT != 0 {
                return Err(MapError::Conflict);
            }
            *slot = entry;
        }
        Ok(())
    }

    /// Table that entry `index` points to, created if missing. Upper levels allow
    /// everything; the last level carries the real permissions.
    fn next_table(&mut self, table: u64, index: u64) -> Result<u64, MapError> {
        let slot = self.slot(table, index);
        // SAFETY: `slot` points into a table owned by `self`.
        let entry = unsafe { *slot };
        if entry & PRESENT == 0 {
            let frame = self.frames.zeroed_frame().ok_or(MapError::OutOfMemory)?;
            // SAFETY: as above.
            unsafe { *slot = frame | PRESENT | WRITABLE };
            return Ok(frame);
        }
        if entry & LARGE != 0 { Err(MapError::Conflict) } else { Ok(entry & ADDRESS) }
    }

    /// Entry `index` (modulo 512) of a table.
    fn slot(&self, table: u64, index: u64) -> *mut u64 {
        self.frames.pointer(table).wrapping_add((index & 511) as usize)
    }
}

/// Calls `found` with the physical address of every table that hangs from `root`, itself
/// included, and each one after those that hang from it. `pointer` is as in [`FrameSource`].
///
/// # Safety
/// `root` must be the root of a tree of valid tables that nobody is changing.
pub unsafe fn for_each_table(root: u64, pointer: fn(u64) -> *mut u64, found: &mut impl FnMut(u64)) {
    // SAFETY: promised by the caller.
    unsafe { visit(root, 4, pointer, found) }
}

/// # Safety
/// As [`for_each_table`], for a table of the given level: 4 for the root, 1 for the last.
unsafe fn visit(table: u64, level: u32, pointer: fn(u64) -> *mut u64, found: &mut impl FnMut(u64)) {
    for index in 0..if level > 1 { 512 } else { 0 } {
        // SAFETY: a table has 512 entries, and one that is present and does not map a page
        // points to a table of the next level.
        unsafe {
            let entry = *pointer(table).add(index);
            if entry & PRESENT != 0 && entry & LARGE == 0 {
                visit(entry & ADDRESS, level - 1, pointer, found);
            }
        }
    }
    found(table);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{Layout, alloc_zeroed};

    /// Leaks frames on purpose: tests are short.
    struct Heap(usize);
    // SAFETY: fresh, zeroed, page-aligned allocations that are never freed or shared.
    unsafe impl FrameSource for Heap {
        fn zeroed_frame(&mut self) -> Option<u64> {
            self.0 = self.0.checked_sub(1)?;
            let layout = Layout::from_size_align(4096, 4096).unwrap();
            // SAFETY: the layout is valid and not empty.
            Some(unsafe { alloc_zeroed(layout) } as u64 - OFFSET)
        }

        fn pointer(&self, frame: u64) -> *mut u64 {
            pointer(frame)
        }
    }

    /// Makes "physical" addresses different from pointers, as in the kernel.
    const OFFSET: u64 = 0x10_0000;

    fn pointer(frame: u64) -> *mut u64 {
        (frame + OFFSET) as *mut u64
    }

    fn tables(frames: usize) -> PageTables<Heap> {
        PageTables::new(Heap(frames), false).unwrap()
    }

    /// Independent page walk: `(physical address, access, page size)`.
    fn walk<F: FrameSource>(tables: &PageTables<F>, virt: u64) -> Option<(u64, Access, u64)> {
        let mut table = tables.root();
        let mut access = Access { writable: true, executable: true, caching: Caching::Normal };
        for shift in [39, 30, 21, 12] {
            let index = (virt >> shift) & 511;
            // SAFETY: tables come from `Heap` and are never freed.
            let entry = unsafe { *pointer(table).add(index as usize) };
            if entry & 1 == 0 {
                return None;
            }
            access.writable &= entry & 2 != 0;
            access.executable &= entry >> 63 == 0;
            let next = entry & 0x000f_ffff_ffff_f000;
            if shift == 12 || entry & 0x80 != 0 {
                access.caching = [
                    Caching::Normal,
                    Caching::WriteCombining,
                    Caching::Normal, /* unused */
                    Caching::Uncached,
                ][(entry >> 3 & 3) as usize];
                let size = 1u64 << shift;
                return Some((next + virt % size, access, size));
            }
            table = next;
        }
        unreachable!()
    }

    const RW: Access = Access { writable: true, executable: false, caching: Caching::Normal };
    const RX: Access = Access { writable: false, executable: true, caching: Caching::Normal };
    const HIGH: u64 = 0xffff_ffff_8000_0000;

    #[test]
    fn neighbouring_pages_keep_their_own_permissions() {
        let mut t = tables(64);
        t.map(HIGH, 0x10_0000, 0x2000, RX).unwrap();
        t.map(HIGH + 0x3000, 0x10_3000, 0x1000, RW).unwrap();
        assert_eq!(walk(&t, HIGH + 0x1234), Some((0x10_1234, RX, 4096)));
        assert_eq!(walk(&t, HIGH + 0x3000), Some((0x10_3000, RW, 4096)));
        assert_eq!(walk(&t, HIGH + 0x2000), None); // guard page
        assert_eq!(walk(&t, HIGH + 0x4000), None);
        assert_eq!(walk(&t, 0), None);
    }

    #[test]
    fn large_pages_are_used_only_where_they_fit_exactly() {
        let mut t = tables(64);
        let (start, end) = (LARGE_PAGE_SIZE - 0x1000, 2 * LARGE_PAGE_SIZE + 0x1000);
        t.map(HIGH + start, start, end - start, RW).unwrap();
        assert_eq!(walk(&t, HIGH + start), Some((start, RW, 4096)));
        assert_eq!(walk(&t, HIGH + LARGE_PAGE_SIZE + 5), Some((LARGE_PAGE_SIZE + 5, RW, LARGE_PAGE_SIZE)));
        assert_eq!(walk(&t, HIGH + 2 * LARGE_PAGE_SIZE), Some((2 * LARGE_PAGE_SIZE, RW, 4096)));
        assert_eq!(walk(&t, HIGH + end), None);
        // Same size, but virtual and physical are misaligned with each other.
        t.map(0x4000_0000, 0x1000, LARGE_PAGE_SIZE, RW).unwrap();
        assert_eq!(walk(&t, 0x4000_0000), Some((0x1000, RW, 4096)));
    }

    #[test]
    fn memory_above_4_gib_is_reachable() {
        let mut t = tables(64);
        let phys = 23 << 30;
        t.map(0xffff_8000_0000_0000 + phys, phys, LARGE_PAGE_SIZE, RW).unwrap();
        assert_eq!(walk(&t, 0xffff_8000_0000_0000 + phys + 7), Some((phys + 7, RW, LARGE_PAGE_SIZE)));
    }

    #[test]
    fn caching_can_be_chosen_for_both_page_sizes() {
        let mut t = tables(64);
        for (caching, virt) in [(Caching::WriteCombining, HIGH), (Caching::Uncached, HIGH + 0x4000_0000)] {
            let device = Access { caching, ..RW };
            t.map(virt, 0x8000_0000, LARGE_PAGE_SIZE + 0x1000, device).unwrap();
            assert_eq!(walk(&t, virt), Some((0x8000_0000, device, LARGE_PAGE_SIZE)));
            assert_eq!(walk(&t, virt + LARGE_PAGE_SIZE), Some((0x8020_0000, device, 4096)));
        }
    }

    #[test]
    fn tables_in_use_can_grow() {
        let mut t = tables(64);
        t.map(HIGH, 0x10_0000, 0x1000, RX).unwrap();
        let root = t.root();
        // SAFETY: `t` is not used any more.
        let mut t = unsafe { PageTables::open(root, Heap(1), true) };
        t.map(HIGH + 0x1000, 0x20_0000, 0x1000, RW).unwrap(); // in the same table
        assert_eq!(walk(&t, HIGH), Some((0x10_0000, RX, 4096)));
        assert_eq!(walk(&t, HIGH + 0x1000), Some((0x20_0000, RW, 4096)));
        assert_eq!(t.map(HIGH, 0, 0x1000, RW), Err(MapError::Conflict));
        t.map(HIGH + HUGE_PAGE_SIZE, 0, HUGE_PAGE_SIZE, RW).unwrap();
        assert_eq!(t.map(HIGH + LARGE_PAGE_SIZE, 0, 0x1000, RW), Ok(()));
        assert_eq!(t.map(HIGH + 2 * LARGE_PAGE_SIZE, 0, 0x1000, RW), Err(MapError::OutOfMemory));
    }

    #[test]
    fn huge_pages_are_used_only_if_the_cpu_has_them_and_where_they_fit() {
        const DIRECT: u64 = 0xffff_8000_0000_0000;
        let (start, end) = (HUGE_PAGE_SIZE - LARGE_PAGE_SIZE, 3 * HUGE_PAGE_SIZE + 0x1000);
        let mut t = PageTables::new(Heap(64), true).unwrap();
        t.map(DIRECT + start, start, end - start, RW).unwrap();
        assert_eq!(walk(&t, DIRECT + start), Some((start, RW, LARGE_PAGE_SIZE)));
        for at in [HUGE_PAGE_SIZE, 2 * HUGE_PAGE_SIZE + 0x1234_5678] {
            assert_eq!(walk(&t, DIRECT + at), Some((at, RW, HUGE_PAGE_SIZE)));
        }
        assert_eq!(walk(&t, DIRECT + 3 * HUGE_PAGE_SIZE), Some((3 * HUGE_PAGE_SIZE, RW, 4096)));
        assert_eq!(walk(&t, DIRECT + end), None);
        assert_eq!(t.map(DIRECT + HUGE_PAGE_SIZE + 0x1000, 0, 0x1000, RW), Err(MapError::Conflict));
        assert_eq!(t.map(DIRECT, 0, HUGE_PAGE_SIZE, RW), Err(MapError::Conflict));

        let mut t = tables(64);
        t.map(DIRECT + HUGE_PAGE_SIZE, HUGE_PAGE_SIZE, HUGE_PAGE_SIZE, RW).unwrap();
        assert_eq!(walk(&t, DIRECT + HUGE_PAGE_SIZE), Some((HUGE_PAGE_SIZE, RW, LARGE_PAGE_SIZE)));
    }

    #[test]
    fn every_table_is_found_once_and_after_those_below_it() {
        let mut t = PageTables::new(Heap(64), true).unwrap();
        t.map(HIGH, 0, 0x1000, RX).unwrap(); // three tables more
        t.map(HIGH + LARGE_PAGE_SIZE, 0, LARGE_PAGE_SIZE + 0x1000, RW).unwrap(); // one more
        t.map(0, 0, HUGE_PAGE_SIZE, RW).unwrap(); // one more
        let used = 64 - t.frames.0;
        let mut found = Vec::new();
        // SAFETY: just built, and only used here.
        unsafe { for_each_table(t.root(), pointer, &mut |table| found.push(table)) };
        assert_eq!((found.len(), used, found.last()), (6, 6, Some(&t.root())));
        for (i, table) in found.iter().enumerate() {
            // SAFETY: as above.
            let entries = unsafe { std::slice::from_raw_parts(pointer(*table), 512) };
            for entry in entries.iter().filter(|e| **e & PRESENT != 0) {
                assert!(!found[i..].contains(&(entry & ADDRESS)));
            }
        }
        found.sort();
        found.dedup();
        assert_eq!(found.len(), 6);
    }

    #[test]
    fn mistakes_are_reported_instead_of_overwriting() {
        let mut t = tables(64);
        t.map(HIGH, 0, 0x1000, RX).unwrap();
        assert_eq!(t.map(HIGH, 0x5000, 0x1000, RW), Err(MapError::Conflict));
        assert_eq!(t.map(HIGH, 0, LARGE_PAGE_SIZE, RW), Err(MapError::Conflict));
        t.map(0, 0, LARGE_PAGE_SIZE, RW).unwrap();
        assert_eq!(t.map(0x1000, 0, 0x1000, RW), Err(MapError::Conflict));
        assert_eq!(t.map(1, 0, 0x1000, RW), Err(MapError::Unaligned));
        assert_eq!(t.map(0, 0, 0x10, RW), Err(MapError::Unaligned));
        assert_eq!(tables(1).map(0, 0, 0x1000, RW), Err(MapError::OutOfMemory));
    }
}
