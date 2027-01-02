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

//! From the UEFI memory map to the one the kernel receives.

use alisio_abi::boot::{MemoryKind, MemoryRegion, ram_ranges};

/// Meaning of an `EFI_MEMORY_TYPE` once boot services have ended
/// (UEFI 2.10, table 7.6). Unknown types are never touched.
pub fn kind_after_boot(uefi_type: u32, attributes: u64) -> MemoryKind {
    /// `EFI_MEMORY_SP`: earmarked for a device or application (UEFI 2.10, 7.2.3).
    const SPECIFIC_PURPOSE: u64 = 1 << 18;
    match uefi_type {
        // Loader code, boot services code and data, conventional memory.
        1 | 3 | 4 | 7 if attributes & SPECIFIC_PURPOSE == 0 => MemoryKind::USABLE,
        2 => MemoryKind::BOOT_DATA,
        5 | 6 => MemoryKind::FIRMWARE,
        9 => MemoryKind::ACPI_TABLES,
        10 => MemoryKind::ACPI_NVS,
        _ => MemoryKind::RESERVED,
    }
}

/// Sorts regions and joins neighbours of the same kind. Returns how many remain.
/// Firmware promises neither order nor compactness.
pub fn normalize(regions: &mut [MemoryRegion]) -> usize {
    regions.sort_unstable_by_key(|r| r.start);
    let mut kept = 0;
    for i in 0..regions.len() {
        let next = regions[i];
        if kept > 0 && regions[kept - 1].kind == next.kind && regions[kept - 1].end() == next.start {
            regions[kept - 1].pages += next.pages;
        } else {
            regions[kept] = next;
            kept += 1;
        }
    }
    kept
}

/// Whether any RAM lies in `[start, end)`.
pub fn overlaps_ram(regions: &[MemoryRegion], start: u64, end: u64) -> bool {
    ram_ranges(regions).any(|(first, last)| first < end && start < last)
}

#[cfg(test)]
mod tests {
    use super::*;

    const U: MemoryKind = MemoryKind::USABLE;
    const B: MemoryKind = MemoryKind::BOOT_DATA;
    const R: MemoryKind = MemoryKind::RESERVED;

    #[test]
    fn memory_types_follow_the_uefi_table() {
        let kinds: Vec<_> = (0..17).map(|t| kind_after_boot(t, 0).0).collect();
        let (f, a, n) = (MemoryKind::FIRMWARE, MemoryKind::ACPI_TABLES, MemoryKind::ACPI_NVS);
        assert_eq!(kinds, [R, U, B, U, U, f, f, U, R, a, n, R, R, R, R, R, R].map(|k| k.0));
    }

    #[test]
    fn memory_earmarked_for_a_device_is_not_general_purpose() {
        const EFI_MEMORY_SP: u64 = 0x40000;
        assert_eq!(kind_after_boot(7, EFI_MEMORY_SP), R);
    }

    #[test]
    fn normalizing_sorts_and_joins() {
        let mut map = [
            MemoryRegion::new(0x5000, 1, U),
            MemoryRegion::new(0x0, 2, U),
            MemoryRegion::new(0x3000, 2, B),
            MemoryRegion::new(0x2000, 1, U),
        ];
        let n = normalize(&mut map);
        assert_eq!(
            map[..n],
            [MemoryRegion::new(0, 3, U), MemoryRegion::new(0x3000, 2, B), MemoryRegion::new(0x5000, 1, U)]
        );
        assert_eq!(normalize(&mut []), 0);
    }

    #[test]
    fn overlaps_with_ram_are_found() {
        let map = [
            MemoryRegion::new(0, 3, U),
            MemoryRegion::new(0x3000, 2, B),
            MemoryRegion::new(0x5000, 1, R),
            MemoryRegion::new(0x6000, 1, U),
            MemoryRegion::new(0x9000, 1, B),
        ];
        assert!(!overlaps_ram(&map, 0x5000, 0x6000) && !overlaps_ram(&map, 0x7000, 0x9000));
        assert!(!overlaps_ram(&map, 0xa000, 0xb000));
        assert!(overlaps_ram(&map, 0x5000, 0x6001) && overlaps_ram(&map, 0x4fff, 0x6000));
        assert!(overlaps_ram(&map, 0, u64::MAX));
    }
}
