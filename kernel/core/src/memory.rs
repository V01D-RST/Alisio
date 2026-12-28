//! Reasoning about the physical memory map.

use alisio_abi::boot::{MemoryKind, MemoryRegion, PAGE_SIZE};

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
