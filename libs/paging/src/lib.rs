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

//! Builds 4-level page tables, for the loader and for the kernel.
//!
//! Formats from Intel SDM vol. 3A (253668-093), section 5.5 "4-Level Paging and 5-Level Paging".
#![cfg_attr(not(test), no_std)]

use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};

use alisio_abi::boot::PAGE_SIZE;

pub const LARGE_PAGE_SIZE: u64 = 2 * 1024 * 1024;
pub const HUGE_PAGE_SIZE: u64 = 1024 * 1024 * 1024;

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
/// Position of the number that selects an entry of the page attribute table: bits 3 and 4,
/// PWT and PCD (table 14-11).
const CACHING_SHIFT: u32 = 3;
const LARGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    /// Programs can use it too, not only the kernel.
    pub user: bool,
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

/// Memory that is mapped with a single entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    /// Address of its first byte.
    pub virt: u64,
    pub phys: u64,
    /// 4 KiB, 2 MiB or 1 GiB.
    pub size: u64,
    pub access: Access,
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
            table = self.next_table(table, virt >> shift, access.user)?;
        }
        let entry = entry(phys, access) | if size > PAGE_SIZE { LARGE } else { 0 };
        let slot = self.slot(table, virt >> last);
        if slot.load(Ordering::Relaxed) & PRESENT != 0 {
            return Err(MapError::Conflict);
        }
        slot.store(entry, Ordering::Release);
        Ok(())
    }

    /// Removes the pages of `[virt, virt + size)`, all of them of 4 KiB. It does not matter if
    /// some are missing. The tables stay, because more pages may come.
    ///
    /// The CPUs may still remember those pages, and use them until they are told to forget them
    /// (5.10.5).
    pub fn unmap(&mut self, virt: u64, size: u64) -> Result<(), MapError> {
        self.for_each_page(virt, size, |slot| slot.store(0, Ordering::Relaxed))
    }

    /// Nobody can write in the pages of `[virt, virt + size)`, all of them of 4 KiB, once the CPUs
    /// have forgotten what there was, as in [`Self::unmap`]. It does not matter if some are missing.
    pub fn protect(&mut self, virt: u64, size: u64) -> Result<(), MapError> {
        // The CPU may be noting there that somebody has used the page. Nobody looks at that.
        let protect =
            |slot: &AtomicU64| slot.store(slot.load(Ordering::Relaxed) & !WRITABLE, Ordering::Relaxed);
        self.for_each_page(virt, size, protect)
    }

    /// Changes the page of 4 KiB at `virt` for another one, or what it allows. The CPUs may still
    /// remember what there was. If there was nothing, there still is nothing.
    pub fn replace(&mut self, virt: u64, phys: u64, access: Access) -> Result<(), MapError> {
        if !phys.is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Unaligned);
        }
        self.for_each_page(virt, PAGE_SIZE, |slot| slot.store(entry(phys, access), Ordering::Release))
    }

    /// Visits the entries of the pages of 4 KiB that there are in `[virt, virt + size)`.
    fn for_each_page(&self, virt: u64, size: u64, visit: impl Fn(&AtomicU64)) -> Result<(), MapError> {
        if !(virt | size).is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Unaligned);
        }
        let mut next = virt;
        while next < virt + size {
            match self.last_table(next)? {
                Some(table) => {
                    let slot = self.slot(table, next >> 12);
                    if slot.load(Ordering::Relaxed) & PRESENT != 0 {
                        visit(slot);
                    }
                    next += PAGE_SIZE;
                }
                // There is nothing in all that a table reaches.
                None => next = (next + 1).next_multiple_of(LARGE_PAGE_SIZE),
            }
        }
        Ok(())
    }

    /// The table that has the entry of a 4 KiB page, if there is one.
    fn last_table(&self, virt: u64) -> Result<Option<u64>, MapError> {
        let mut table = self.root;
        for shift in [39, 30, 21] {
            let entry = self.slot(table, virt >> shift).load(Ordering::Relaxed);
            match entry {
                _ if entry & PRESENT == 0 => return Ok(None),
                _ if entry & LARGE != 0 => return Err(MapError::Conflict),
                _ => table = entry & ADDRESS,
            }
        }
        Ok(Some(table))
    }

    /// Creates the tables that some entries of the root point to, those that are missing.
    pub fn reserve(&mut self, entries: Range<u64>) -> Result<(), MapError> {
        entries.into_iter().try_for_each(|index| self.next_table(self.root, index, false).map(drop))
    }

    /// Table that entry `index` points to, created if missing. Upper levels allow
    /// everything, except that programs only get through those made for them; the last level
    /// carries the real permissions.
    fn next_table(&mut self, table: u64, index: u64, user: bool) -> Result<u64, MapError> {
        let entry = self.slot(table, index).load(Ordering::Relaxed);
        if entry & PRESENT == 0 {
            let frame = self.frames.zeroed_frame().ok_or(MapError::OutOfMemory)?;
            let entry = frame | PRESENT | WRITABLE | if user { USER } else { 0 };
            // A CPU that sees the entry must also see the zeros in the table.
            self.slot(table, index).store(entry, Ordering::Release);
            return Ok(frame);
        }
        let is_closed = user && entry & USER == 0;
        if entry & LARGE != 0 || is_closed { Err(MapError::Conflict) } else { Ok(entry & ADDRESS) }
    }

    /// Entry `index` (modulo 512) of a table, which CPUs can read at any time.
    fn slot(&self, table: u64, index: u64) -> &AtomicU64 {
        // SAFETY: the frame is a table owned by `self`, and only `self` changes it.
        unsafe { AtomicU64::from_ptr(self.frames.pointer(table).add((index & 511) as usize)) }
    }
}

/// The entry of a page, except for its size.
fn entry(phys: u64, access: Access) -> u64 {
    let mut entry = phys | PRESENT | (access.caching as u64) << CACHING_SHIFT;
    if access.user {
        entry |= USER;
    }
    if access.writable {
        entry |= WRITABLE;
    }
    if !access.executable {
        entry |= NO_EXECUTE;
    }
    entry
}

/// What an entry allows if those above it do too.
const EVERYTHING: u64 = WRITABLE | USER;

/// Describes a page of `size` bytes that contains `virt`. `allowed` is what its entry and all
/// those above it allow together.
fn page(virt: u64, entry: u64, allowed: u64, size: u64) -> Page {
    let access = Access {
        user: allowed & USER != 0,
        writable: allowed & WRITABLE != 0,
        executable: allowed & NO_EXECUTE == 0,
        caching: match entry >> CACHING_SHIFT & 3 {
            1 => Caching::WriteCombining,
            // 2 is another kind of uncached, which nothing here uses.
            2 | 3 => Caching::Uncached,
            _ => Caching::Normal,
        },
    };
    Page { virt: virt / size * size, phys: entry & (ADDRESS / size * size), size, access }
}

/// The page that contains an address, if it is mapped in the tables that hang from `root`.
/// `pointer` is as in [`FrameSource`].
///
/// # Safety
/// `root` must be the root of a tree of valid tables, and nobody may be freeing them.
pub unsafe fn find(root: u64, pointer: fn(u64) -> *mut u64, virt: u64) -> Option<Page> {
    let (mut table, mut above) = (root, EVERYTHING);
    for shift in [39, 30, 21, 12] {
        // SAFETY: promised by the caller, and a table has 512 entries.
        let entry = unsafe { *pointer(table).add((virt >> shift & 511) as usize) };
        let allowed = above & entry & EVERYTHING | (above | entry) & NO_EXECUTE;
        match entry {
            _ if entry & PRESENT == 0 => return None,
            _ if shift == 12 || entry & LARGE != 0 => return Some(page(virt, entry, allowed, 1 << shift)),
            _ => (table, above) = (entry & ADDRESS, allowed),
        }
    }
    unreachable!("the last level only has pages")
}

/// Calls `found` with every page that can be reached from `root`, in the order of their
/// addresses. `pointer` is as in [`FrameSource`].
///
/// # Safety
/// `root` must be the root of a tree of valid tables that nobody is changing.
pub unsafe fn for_each_page(root: u64, pointer: fn(u64) -> *mut u64, found: &mut impl FnMut(Page)) {
    // SAFETY: promised by the caller.
    unsafe { visit_pages(root, 39, 0, EVERYTHING, pointer, found) }
}

/// # Safety
/// As [`for_each_page`], for a table whose entries are `1 << shift` bytes each, from `start`.
unsafe fn visit_pages(
    table: u64,
    shift: u32,
    start: u64,
    above: u64,
    pointer: fn(u64) -> *mut u64,
    found: &mut impl FnMut(Page),
) {
    for index in 0..512 {
        // SAFETY: a table has 512 entries, and one that is present and does not map a page
        // points to a table of the next level.
        unsafe {
            let entry = *pointer(table).add(index as usize);
            let allowed = above & entry & EVERYTHING | (above | entry) & NO_EXECUTE;
            // The highest bit of the address is repeated in all those above it (5.5).
            let virt = ((start | index << shift) << 16) as i64 >> 16;
            match entry {
                _ if entry & PRESENT == 0 => (),
                _ if shift == 12 || entry & LARGE != 0 => {
                    found(page(virt as u64, entry, allowed, 1 << shift))
                }
                _ => visit_pages(entry & ADDRESS, shift - 9, virt as u64, allowed, pointer, found),
            }
        }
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
        let mut access = Access { user: true, writable: true, executable: true, caching: Caching::Normal };
        for shift in [39, 30, 21, 12] {
            let index = (virt >> shift) & 511;
            // SAFETY: tables come from `Heap` and are never freed.
            let entry = unsafe { *pointer(table).add(index as usize) };
            if entry & 1 == 0 {
                return None;
            }
            access.writable &= entry & 2 != 0;
            access.user &= entry & 4 != 0;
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

    const RW: Access = Access { user: false, writable: true, executable: false, caching: Caching::Normal };
    const RX: Access = Access { user: false, writable: false, executable: true, caching: Caching::Normal };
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
    fn programs_only_reach_what_is_for_them() {
        let mut t = tables(64);
        let program = Access { user: true, ..RX };
        t.map(0x40_0000, 0x10_0000, 0x1000, program).unwrap();
        t.map(HIGH, 0x20_0000, 0x1000, RX).unwrap();
        assert_eq!(walk(&t, 0x40_0000), Some((0x10_0000, program, 4096)));
        assert_eq!(walk(&t, HIGH), Some((0x20_0000, RX, 4096)));
        // The tables on the way to the kernel's pages do not let them through either.
        assert_eq!(t.map(HIGH + 0x1000, 0x30_0000, 0x1000, program), Err(MapError::Conflict));
        // Their neighbours are still the kernel's.
        t.map(0x40_1000, 0x30_0000, 0x1000, RW).unwrap();
        assert_eq!(walk(&t, 0x40_1000), Some((0x30_0000, RW, 4096)));
    }

    #[test]
    fn a_page_can_be_looked_up() {
        let mut t = PageTables::new(Heap(64), true).unwrap();
        let program = Access { user: true, ..RW };
        t.map(0x40_0000, 0x10_0000, 0x2000, program).unwrap();
        t.map(HIGH, 0, LARGE_PAGE_SIZE, RX).unwrap();
        t.map(
            HIGH - HUGE_PAGE_SIZE,
            HUGE_PAGE_SIZE,
            HUGE_PAGE_SIZE,
            Access { caching: Caching::Uncached, ..RW },
        )
        .unwrap();
        let addresses =
            [0, 0x40_0000, 0x40_1fff, 0x40_2000, HIGH + 0x12345, HIGH + LARGE_PAGE_SIZE, HIGH - 1, u64::MAX];
        for address in addresses {
            // SAFETY: just built, and only used here.
            let found = unsafe { find(t.root(), pointer, address) };
            let expected = walk(&t, address);
            assert_eq!(
                found.map(|p| (p.phys + (address - p.virt), p.access, p.size)),
                expected,
                "{address:#x}"
            );
            assert!(found.is_none_or(|p| p.virt.is_multiple_of(p.size)));
        }
    }

    #[test]
    fn every_page_is_listed_with_its_address() {
        let mut t = PageTables::new(Heap(64), true).unwrap();
        let program = Access { user: true, ..RX };
        t.map(0x7fff_ffff_e000, 0x5000, 0x1000, program).unwrap();
        t.map(0xffff_8000_0000_0000, 0, HUGE_PAGE_SIZE, RW).unwrap();
        t.map(HIGH, LARGE_PAGE_SIZE, LARGE_PAGE_SIZE + 0x1000, RX).unwrap();
        let mut found = Vec::new();
        // SAFETY: just built, and only used here.
        unsafe { for_each_page(t.root(), pointer, &mut |page| found.push(page)) };
        let page = |virt, phys, size, access| Page { virt, phys, size, access };
        let expected = [
            page(0x7fff_ffff_e000, 0x5000, 0x1000, program),
            page(0xffff_8000_0000_0000, 0, HUGE_PAGE_SIZE, RW),
            page(HIGH, LARGE_PAGE_SIZE, LARGE_PAGE_SIZE, RX),
            page(HIGH + LARGE_PAGE_SIZE, 2 * LARGE_PAGE_SIZE, 0x1000, RX),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn pages_can_stop_allowing_writes_until_they_are_replaced() {
        let mut t = tables(64);
        let (data, code) = (Access { user: true, ..RW }, Access { user: true, ..RX });
        let read_only = Access { writable: false, ..data };
        let start = LARGE_PAGE_SIZE - 0x2000; // in two tables
        t.map(start, 0x10_0000, 0x1000, data).unwrap();
        t.map(start + 0x1000, 0x20_0000, 0x1000, code).unwrap();
        t.map(start + 0x3000, 0x30_0000, 0x2000, data).unwrap();
        t.protect(start, 0x4000).unwrap();
        assert_eq!(walk(&t, start), Some((0x10_0000, read_only, 4096)));
        assert_eq!(walk(&t, start + 0x1000), Some((0x20_0000, code, 4096)));
        assert_eq!(walk(&t, start + 0x2000), None);
        assert_eq!(walk(&t, start + 0x3000), Some((0x30_0000, read_only, 4096)));
        assert_eq!(walk(&t, start + 0x4000), Some((0x30_1000, data, 4096)), "not that one");

        t.replace(start, 0x40_0000, data).unwrap();
        assert_eq!(walk(&t, start), Some((0x40_0000, data, 4096)));
        // Where there is nothing, nothing comes, and no tables either.
        t.frames.0 = 0;
        t.replace(start + 0x2000, 0x40_0000, data).unwrap();
        t.replace(0x4000_0000, 0x40_0000, data).unwrap();
        assert_eq!([walk(&t, start + 0x2000), walk(&t, 0x4000_0000)], [None; 2]);
        assert_eq!(t.protect(1, 0x1000), Err(MapError::Unaligned));
        assert_eq!(t.replace(start, 1, data), Err(MapError::Unaligned));
    }

    /// So that several roots can share them without being told of each new one.
    #[test]
    fn the_upper_tables_can_be_there_from_the_beginning() {
        let mut t = PageTables::new(Heap(300), false).unwrap();
        t.map(HIGH, 0, 0x1000, RX).unwrap();
        t.reserve(256..512).unwrap();
        assert_eq!(walk(&t, HIGH), Some((0, RX, 4096)));
        // SAFETY: tables come from `Heap` and are never freed.
        let root = unsafe { std::slice::from_raw_parts(pointer(t.root()), 512) }.to_vec();
        t.map(0xffff_8000_0000_0000, 0, 0x1000, RW).unwrap();
        // SAFETY: as above.
        assert_eq!(root, unsafe { std::slice::from_raw_parts(pointer(t.root()), 512) });
        assert!(
            root[..256].iter().all(|entry| *entry == 0) && root[256..].iter().all(|entry| *entry & 1 == 1)
        );
        assert_eq!(tables(1).reserve(0..1), Err(MapError::OutOfMemory));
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

    #[test]
    fn what_is_removed_can_be_replaced() {
        let mut t = tables(64);
        // The end of what one table reaches, and the start of the next.
        let start = 0x3f_e000;
        t.map(start, 0x10_0000, 0x4000, RW).unwrap();
        t.unmap(start + 0x1000, 0x2000).unwrap();
        assert_eq!(walk(&t, start), Some((0x10_0000, RW, 4096)));
        assert_eq!([walk(&t, start + 0x1000), walk(&t, start + 0x2000)], [None, None]);
        assert_eq!(walk(&t, start + 0x3000), Some((0x10_3000, RW, 4096)));
        t.map(start + 0x1000, 0x20_0000, 0x1000, RX).unwrap();
        assert_eq!(walk(&t, start + 0x1000), Some((0x20_0000, RX, 4096)));
    }

    #[test]
    fn removing_goes_over_what_is_missing_but_not_over_large_pages() {
        let mut t = tables(64);
        t.map(0x1_0000, 0x10_0000, 0x1000, RW).unwrap();
        t.map(0x80_0000, 0x40_0000, 0x1000, RW).unwrap();
        t.map(0x4000_0000, 0x40_0000, 0x20_0000, RW).unwrap();
        t.unmap(0x1000, 0x100_0000).unwrap();
        assert_eq!([walk(&t, 0x1_0000), walk(&t, 0x80_0000)], [None, None]);
        assert_eq!(t.unmap(0x4000_0000, 0x1000), Err(MapError::Conflict));
        assert!(walk(&t, 0x4000_0000).is_some());
        assert_eq!(t.unmap(0x1001, 0x1000), Err(MapError::Unaligned));
        assert_eq!(t.unmap(0x1000, 0x1001), Err(MapError::Unaligned));
    }
}
