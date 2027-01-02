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

//! Reasoning about the physical memory map.

use alisio_abi::boot::{MemoryKind, MemoryRegion, PAGE_SIZE, ram_ranges};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    /// Regions are not sorted, or two of them overlap.
    Unordered,
    /// A region runs past the end of the address space.
    Wraps,
    /// There is no usable memory at all.
    NoUsableMemory,
}

/// Checks the invariants promised by the loader and returns the usable bytes.
pub fn usable_bytes(regions: &[MemoryRegion]) -> Result<u64, MapError> {
    let mut previous_end = 0;
    let mut usable = 0;
    for region in regions {
        let size = region.pages.checked_mul(PAGE_SIZE).ok_or(MapError::Wraps)?;
        let end = region.start.checked_add(size).ok_or(MapError::Wraps)?;
        if region.start < previous_end {
            return Err(MapError::Unordered);
        }
        previous_end = end;
        if region.kind == MemoryKind::USABLE {
            usable += size;
        }
    }
    if usable == 0 { Err(MapError::NoUsableMemory) } else { Ok(usable) }
}

/// Whether all of `[start, start + len)` is RAM, and therefore in the direct map, unless it
/// is the kernel itself.
/// `regions` must have passed [`usable_bytes`].
pub fn is_ram(regions: &[MemoryRegion], start: u64, len: u64) -> bool {
    let Some(end) = start.checked_add(len) else { return false };
    ram_ranges(regions).any(|(first, last)| first <= start && start < last && end <= last)
}

/// The parts of `[start, end)` before and after `hole`. Either can be empty.
pub fn without((start, end): (u64, u64), hole: (u64, u64)) -> [(u64, u64); 2] {
    [(start, hole.0.clamp(start, end)), (hole.1.clamp(start, end), end)]
}

/// Two free pages for the other CPUs to start on. They wake up as the first PCs did, so they
/// only reach the first megabyte, whose last part is for the screen and the firmware. The
/// highest ones, because old firmware writes on the lowest even when it should not.
/// `regions` must have passed [`usable_bytes`].
pub fn low_pages(regions: &[MemoryRegion]) -> Option<[u64; 2]> {
    const VIDEO_MEMORY: u64 = 0xa_0000;
    let usable = |page: &u64| {
        regions.iter().any(|r| r.kind == MemoryKind::USABLE && (r.start..r.end()).contains(page))
    };
    let all = (1..VIDEO_MEMORY / PAGE_SIZE).map(|number| number * PAGE_SIZE);
    let mut pages = all.rev().filter(usable);
    Some([pages.next()?, pages.next()?])
}

#[cfg(test)]
mod tests {
    use super::*;

    const USABLE: MemoryKind = MemoryKind::USABLE;

    #[test]
    fn counts_only_usable_memory() {
        let map = [
            MemoryRegion::new(0, 16, USABLE),
            MemoryRegion::new(0x10_0000, 4, MemoryKind::BOOT_DATA),
            MemoryRegion::new(0x10_4000, 2, USABLE),
        ];
        assert_eq!(usable_bytes(&map), Ok(18 * 4096));
    }

    #[test]
    fn a_hole_splits_a_range_in_two() {
        let parts = |start, end, hole| without((start, end), hole).into_iter().filter(|(s, e)| s < e);
        assert!(parts(10, 20, (13, 15)).eq([(10, 13), (15, 20)]));
        assert!(parts(10, 20, (10, 15)).eq([(15, 20)]));
        assert!(parts(10, 20, (13, 20)).eq([(10, 13)]));
        assert!(parts(10, 20, (5, 12)).eq([(12, 20)]));
        assert!(parts(10, 20, (18, 30)).eq([(10, 18)]));
        assert!(parts(10, 20, (5, 25)).eq([]));
        for elsewhere in [(0, 5), (0, 10), (20, 25), (30, 40)] {
            assert!(parts(10, 20, elsewhere).eq([(10, 20)]), "{elsewhere:?}");
        }
        for (start, end) in without((10, 20), (30, 40)).into_iter().chain(without((10, 20), (0, 5))) {
            assert!(start <= end, "sizes must not be negative");
        }
    }

    /// Below 1 MiB, from the same logs as the maps in `page_allocator`, and QEMU's.
    #[test]
    fn other_cpus_start_on_low_pages_that_nobody_uses() {
        let region = |start, end, kind| MemoryRegion::new(start, (end - start) / PAGE_SIZE, kind);
        let hp = [
            region(0, 0x5_8000, USABLE),
            region(0x5_8000, 0x5_9000, MemoryKind::RESERVED),
            region(0x5_9000, 0x9_e000, USABLE),
            region(0x9_e000, 0x10_0000, MemoryKind::RESERVED),
            region(0x10_0000, 0x4000_0000, USABLE),
        ];
        assert_eq!(low_pages(&hp), Some([0x9_d000, 0x9_c000]));
        let lenovo = [region(0, 0x9_f000, USABLE), region(0x10_0000, 0x6c22_9000, USABLE)];
        assert_eq!(low_pages(&lenovo), Some([0x9_e000, 0x9_d000]));
        // Video memory is never RAM, whatever the map says.
        assert_eq!(low_pages(&[region(0, 0x80_0000, USABLE)]), Some([0x9_f000, 0x9_e000]));
        // One page at a time, and what the loader left there is not free.
        let scattered = [
            region(0x1000, 0x2000, USABLE),
            region(0x2000, 0x3000, MemoryKind::BOOT_DATA),
            region(0x3000, 0x4000, USABLE),
        ];
        assert_eq!(low_pages(&scattered), Some([0x3000, 0x1000]));
        // Page 0 is special, and one is not enough.
        assert_eq!(low_pages(&[region(0, 0x2000, USABLE)]), None);
        assert_eq!(low_pages(&[region(0x10_0000, 0x4000_0000, USABLE)]), None);
        assert_eq!(low_pages(&[]), None);
    }

    #[test]
    fn knows_what_is_ram() {
        let map = [
            MemoryRegion::new(0x1000, 1, USABLE),
            MemoryRegion::new(0x2000, 1, MemoryKind::ACPI_TABLES),
            MemoryRegion::new(0x3000, 1, MemoryKind::RESERVED),
            MemoryRegion::new(0x5000, 1, USABLE),
        ];
        assert!(is_ram(&map, 0x1000, 0x1000) && is_ram(&map, 0x1ffc, 8) && is_ram(&map, 0x2fff, 1));
        assert!(is_ram(&map, 0x5000, 0x1000));
        for (start, len) in [(0xfff, 2), (0x2ff8, 16), (0x3000, 1), (0x4ff8, 16), (0x5ff8, 9), (0x9000, 1)] {
            assert!(!is_ram(&map, start, len), "{start:#x} + {len}");
        }
        assert!(!is_ram(&map, u64::MAX, 2) && !is_ram(&map, 0x1000, u64::MAX) && !is_ram(&[], 0, 1));
    }

    #[test]
    fn rejects_maps_that_would_hand_out_memory_twice() {
        let overlap = [MemoryRegion::new(0, 16, USABLE), MemoryRegion::new(0xf000, 1, USABLE)];
        assert_eq!(usable_bytes(&overlap), Err(MapError::Unordered));
        let unsorted = [MemoryRegion::new(0x2000, 1, USABLE), MemoryRegion::new(0, 1, USABLE)];
        assert_eq!(usable_bytes(&unsorted), Err(MapError::Unordered));
        let wraps = [MemoryRegion::new(0x1000, u64::MAX, USABLE)];
        assert_eq!(usable_bytes(&wraps), Err(MapError::Wraps));
        assert_eq!(usable_bytes(&[]), Err(MapError::NoUsableMemory));
    }
}
