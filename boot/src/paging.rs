//! Builds the 4-level page tables the kernel starts with.
//!
//! Formats from Intel SDM vol. 3A (253668-093), section 5.5 "4-Level Paging and 5-Level Paging".
//! While the loader runs, physical addresses equal virtual ones (UEFI 2.10, 2.3.4),
//! so table addresses can be used as pointers.

use alisio_abi::boot::PAGE_SIZE;

pub const LARGE_PAGE_SIZE: u64 = 2 * 1024 * 1024;

const PRESENT: u64 = 1 << 0;
const WRITABLE: u64 = 1 << 1;
/// Selects entry 1 of the page attribute table (table 14-11).
const WRITE_THROUGH: u64 = 1 << 3;
const LARGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub writable: bool,
    pub executable: bool,
    /// For framebuffers. Needs the page attribute table described in `alisio_abi::boot`.
    pub write_combining: bool,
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
/// frame that can be accessed through a pointer of the same value.
pub unsafe trait FrameSource {
    fn zeroed_frame(&mut self) -> Option<u64>;
}

#[derive(Debug)]
pub struct PageTables<F> {
    root: u64,
    frames: F,
}

impl<F: FrameSource> PageTables<F> {
    pub fn new(mut frames: F) -> Result<Self, MapError> {
        let root = frames.zeroed_frame().ok_or(MapError::OutOfMemory)?;
        Ok(Self { root, frames })
    }

    /// Physical address for CR3.
    pub fn root(&self) -> u64 {
        self.root
    }

    /// Maps `[phys, phys + size)` at `virt`, with 2 MiB pages where alignment allows.
    pub fn map(&mut self, virt: u64, phys: u64, size: u64, access: Access) -> Result<(), MapError> {
        if !(virt | phys | size).is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Unaligned);
        }
        let mut done = 0;
        while done < size {
            let (v, p) = (virt + done, phys + done);
            let large = (v | p).is_multiple_of(LARGE_PAGE_SIZE) && size - done >= LARGE_PAGE_SIZE;
            self.map_page(v, p, large, access)?;
            done += if large { LARGE_PAGE_SIZE } else { PAGE_SIZE };
        }
        Ok(())
    }

    fn map_page(&mut self, virt: u64, phys: u64, large: bool, access: Access) -> Result<(), MapError> {
        let upper: &[u32] = if large { &[39, 30] } else { &[39, 30, 21] };
        let mut table = self.root;
        for shift in upper {
            table = self.next_table(table, virt >> shift)?;
        }
        let mut entry = phys | PRESENT;
        if access.writable {
            entry |= WRITABLE;
        }
        if !access.executable {
            entry |= NO_EXECUTE;
        }
        if access.write_combining {
            entry |= WRITE_THROUGH;
        }
        if large {
            entry |= LARGE;
        }
        let slot = Self::slot(table, virt >> if large { 21 } else { 12 });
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
        let slot = Self::slot(table, index);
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
    fn slot(table: u64, index: u64) -> *mut u64 {
        (table as *mut u64).wrapping_add((index & 511) as usize)
    }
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
            Some(unsafe { alloc_zeroed(layout) } as u64)
        }
    }

    /// Independent page walk: `(physical address, access, page size)`.
    fn walk<F: FrameSource>(tables: &PageTables<F>, virt: u64) -> Option<(u64, Access, u64)> {
        let mut table = tables.root();
        let mut access = Access { writable: true, executable: true, write_combining: false };
        for shift in [39, 30, 21, 12] {
            let index = (virt >> shift) & 511;
            // SAFETY: tables come from `Heap` and are never freed.
            let entry = unsafe { *(table as *const u64).add(index as usize) };
            if entry & 1 == 0 {
                return None;
            }
            access.writable &= entry & 2 != 0;
            access.executable &= entry >> 63 == 0;
            let next = entry & 0x000f_ffff_ffff_f000;
            if shift == 12 || entry & 0x80 != 0 {
                access.write_combining = entry & 8 != 0;
                let size = 1u64 << shift;
                return Some((next + virt % size, access, size));
            }
            table = next;
        }
        unreachable!()
    }

    const RW: Access = Access { writable: true, executable: false, write_combining: false };
    const RX: Access = Access { writable: false, executable: true, write_combining: false };
    const HIGH: u64 = 0xffff_ffff_8000_0000;

    #[test]
    fn neighbouring_pages_keep_their_own_permissions() {
        let mut t = PageTables::new(Heap(64)).unwrap();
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
        let mut t = PageTables::new(Heap(64)).unwrap();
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
        let mut t = PageTables::new(Heap(64)).unwrap();
        let phys = 23 << 30;
        t.map(0xffff_8000_0000_0000 + phys, phys, LARGE_PAGE_SIZE, RW).unwrap();
        assert_eq!(walk(&t, 0xffff_8000_0000_0000 + phys + 7), Some((phys + 7, RW, LARGE_PAGE_SIZE)));
    }

    #[test]
    fn write_combining_works_for_both_page_sizes() {
        let mut t = PageTables::new(Heap(64)).unwrap();
        let screen = Access { write_combining: true, ..RW };
        t.map(HIGH, 0x8000_0000, LARGE_PAGE_SIZE + 0x1000, screen).unwrap();
        assert_eq!(walk(&t, HIGH), Some((0x8000_0000, screen, LARGE_PAGE_SIZE)));
        assert_eq!(walk(&t, HIGH + LARGE_PAGE_SIZE), Some((0x8020_0000, screen, 4096)));
    }

    #[test]
    fn mistakes_are_reported_instead_of_overwriting() {
        let mut t = PageTables::new(Heap(64)).unwrap();
        t.map(HIGH, 0, 0x1000, RX).unwrap();
        assert_eq!(t.map(HIGH, 0x5000, 0x1000, RW), Err(MapError::Conflict));
        assert_eq!(t.map(HIGH, 0, LARGE_PAGE_SIZE, RW), Err(MapError::Conflict));
        t.map(0, 0, LARGE_PAGE_SIZE, RW).unwrap();
        assert_eq!(t.map(0x1000, 0, 0x1000, RW), Err(MapError::Conflict));
        assert_eq!(t.map(1, 0, 0x1000, RW), Err(MapError::Unaligned));
        assert_eq!(t.map(0, 0, 0x10, RW), Err(MapError::Unaligned));
        assert_eq!(PageTables::new(Heap(1)).unwrap().map(0, 0, 0x1000, RW), Err(MapError::OutOfMemory));
    }
}
