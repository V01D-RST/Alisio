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

//! What the loader hands to the kernel.
//!
//! At kernel entry the CPU is in 64-bit mode with interrupts off, `rdi` holds the
//! direct-map address of a [`BootInfo`], and these mappings exist:
//! - all RAM at [`DIRECT_MAP_BASE`], writable and not executable;
//! - the kernel image at its link address, with the permissions of each ELF segment;
//! - the framebuffer, if there is one, at [`FRAMEBUFFER_BASE`], writable, not executable
//!   and write-combining: fast to write in order, very slow to read;
//! - the loader's last code page at its physical address, only so that the switch works.
//!
//! Entry 1 of the page attribute table means write-combining; the others keep the values
//! they have after a reset. Global pages are disabled.
//!
//! Nothing else is mapped. The GDT and IDT registers still point to firmware tables
//! that are no longer reachable: the kernel must load its own before any interrupt.

use crate::crash_log;

/// Virtual address where physical address 0 appears.
pub const DIRECT_MAP_BASE: u64 = 0xffff_8000_0000_0000;
/// Lowest address the kernel image may be linked at (top 2 GiB, `code-model=kernel`).
pub const KERNEL_BASE: u64 = 0xffff_ffff_8000_0000;
pub const PAGE_SIZE: u64 = 4096;
/// Virtual address of the framebuffer, above any possible direct map.
pub const FRAMEBUFFER_BASE: u64 = 0xffff_c000_0000_0000;

pub const MAGIC: u64 = u64::from_le_bytes(*b"ALISIOBT");
/// Bumped on every incompatible change; loader and kernel must match exactly.
pub const VERSION: u32 = 8;

/// `len` elements at physical address `addr`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct PhysSlice {
    pub addr: u64,
    pub len: u64,
}

impl PhysSlice {
    pub const EMPTY: Self = Self { addr: 0, len: 0 };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct BootInfo {
    pub magic: u64,
    pub version: u32,
    /// Size of this structure, to catch layout mismatches.
    pub size: u32,
    /// [`MemoryRegion`]s, sorted by address, not overlapping.
    pub memory_map: PhysSlice,
    /// UTF-8 bytes.
    pub cmdline: PhysSlice,
    /// Bytes of physical memory holding the loaded kernel image.
    pub kernel_image: PhysSlice,
    pub framebuffer: Framebuffer,
    /// Places in RAM for copies of the kernel's [log](crate::crash_log), each of [`SIZE`] bytes or
    /// empty. The next start saves it if there is an intact one. All are empty if the loader could
    /// not save it.
    ///
    /// [`SIZE`]: crash_log::SIZE
    pub crash_logs: [PhysSlice; crash_log::COPIES],
    /// What the loader has to tell, in UTF-8: the firmware erases what it writes on the screen.
    pub loader_notes: PhysSlice,
    /// Physical address of the ACPI root pointer (RSDP), or 0.
    pub acpi_root: u64,
    /// Bytes of the first [program](crate::program), as they are on the drive.
    pub first_program: PhysSlice,
    /// Bytes of the [archive](crate::archive) with what that one can start.
    pub other_programs: PhysSlice,
    /// Time-stamp counter of the CPU when the firmware started the loader. It counts from when the
    /// computer was turned on, or restarted.
    pub loader_start: u64,
    /// Where all this came from. It is what decides on which partition the system can write.
    pub boot_partition: BootPartition,
}

/// A partition of a USB disk, as the firmware says that it is, or [`Self::NONE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct BootPartition {
    /// The number that nobody else should have, as it is in the partition table.
    pub id: [u8; 16],
    /// The first sector, and how many there are.
    pub start: u64,
    pub count: u64,
    /// Its place in the partition table, from 1.
    pub number: u32,
    pub reserved: u32,
}

impl BootPartition {
    /// The computer did not start from a USB disk, or the firmware does not say from where.
    pub const NONE: Self = Self::new(0, [0; 16], 0, 0);

    pub const fn new(number: u32, id: [u8; 16], start: u64, count: u64) -> Self {
        Self { id, start, count, number, reserved: 0 }
    }

    /// The same as a few numbers, for a message.
    pub fn to_numbers(&self) -> [u64; 5] {
        let id = u128::from_le_bytes(self.id);
        [self.number.into(), id as u64, (id >> 64) as u64, self.start, self.count]
    }

    pub fn from_numbers([number, low, high, start, count]: [u64; 5]) -> Option<Self> {
        let id = u128::from(high) << 64 | u128::from(low);
        Some(Self::new(number.try_into().ok()?, id.to_le_bytes(), start, count))
    }
}

/// Order of the colours in memory. The fourth byte of each pixel is ignored.
/// A newtype for the same reason as [`MemoryKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct PixelFormat(pub u32);

impl PixelFormat {
    pub const RED_GREEN_BLUE: Self = Self(1);
    pub const BLUE_GREEN_RED: Self = Self(2);

    /// Pixel to store, as a little-endian integer, for a colour given as `0xRRGGBB`.
    pub const fn encode(self, color: u32) -> u32 {
        match self {
            Self::RED_GREEN_BLUE => color.swap_bytes() >> 8,
            _ => color,
        }
    }
}

/// The screen as the firmware left it: 4 bytes per pixel, rows `stride` pixels apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Framebuffer {
    /// Physical address.
    pub addr: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
}

impl Framebuffer {
    /// No screen that the kernel can draw on.
    pub const NONE: Self = Self { addr: 0, width: 0, height: 0, stride: 0, format: PixelFormat(0) };

    /// Whether it can be mapped and drawn on.
    pub fn is_usable(&self) -> bool {
        const MAX: u32 = 16384; // keeps the size under 1 GiB
        (self.format == PixelFormat::RED_GREEN_BLUE || self.format == PixelFormat::BLUE_GREEN_RED)
            && (1..=MAX).contains(&self.width)
            && (1..=MAX).contains(&self.height)
            && (self.width..=MAX).contains(&self.stride)
            && self.addr != 0
            && self.addr.is_multiple_of(PAGE_SIZE)
            && self.addr >> 52 == 0 // the most physical address bits the CPU supports
    }

    pub const fn size_in_bytes(&self) -> u64 {
        self.stride as u64 * self.height as u64 * 4
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootInfoError {
    BadMagic,
    VersionMismatch { found: u32 },
    SizeMismatch { found: u32 },
}

impl BootInfo {
    /// Describes nothing yet; fill in the fields after `size`.
    pub const EMPTY: Self = Self {
        magic: MAGIC,
        version: VERSION,
        size: size_of::<Self>() as u32,
        memory_map: PhysSlice::EMPTY,
        cmdline: PhysSlice::EMPTY,
        kernel_image: PhysSlice::EMPTY,
        framebuffer: Framebuffer::NONE,
        crash_logs: [PhysSlice::EMPTY; crash_log::COPIES],
        loader_notes: PhysSlice::EMPTY,
        acpi_root: 0,
        first_program: PhysSlice::EMPTY,
        other_programs: PhysSlice::EMPTY,
        loader_start: 0,
        boot_partition: BootPartition::NONE,
    };

    /// Must be called before trusting any other field.
    pub fn validate(&self) -> Result<(), BootInfoError> {
        if self.magic != MAGIC {
            return Err(BootInfoError::BadMagic);
        }
        if self.version != VERSION {
            return Err(BootInfoError::VersionMismatch { found: self.version });
        }
        if self.size as usize != size_of::<Self>() {
            return Err(BootInfoError::SizeMismatch { found: self.size });
        }
        Ok(())
    }
}

/// What a physical region may be used for. A newtype rather than an enum, so that
/// an unknown value coming from another binary is not undefined behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct MemoryKind(pub u32);

impl MemoryKind {
    /// Free for any use.
    pub const USABLE: Self = Self(1);
    /// Holds what the loader set up: kernel image, page tables, boot info.
    pub const BOOT_DATA: Self = Self(2);
    /// ACPI tables; reusable once they have been read.
    pub const ACPI_TABLES: Self = Self(3);
    /// Must be preserved, also across sleep.
    pub const ACPI_NVS: Self = Self(4);
    /// Code and data of UEFI runtime services; must be preserved.
    pub const FIRMWARE: Self = Self(5);
    /// Not RAM, or not ours to touch.
    pub const RESERVED: Self = Self(6);

    /// Whether the region is ordinary memory that belongs in the direct map.
    pub const fn is_ram(self) -> bool {
        self.0 >= Self::USABLE.0 && self.0 <= Self::FIRMWARE.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct MemoryRegion {
    pub start: u64,
    pub pages: u64,
    pub kind: MemoryKind,
    pub reserved: u32,
}

impl MemoryRegion {
    pub const fn new(start: u64, pages: u64, kind: MemoryKind) -> Self {
        Self { start, pages, kind, reserved: 0 }
    }

    pub const fn end(&self) -> u64 {
        self.start + self.pages * PAGE_SIZE
    }
}

/// Physical `[start, end)` ranges of RAM in a sorted map, which are those in the direct
/// map, joining neighbours of
/// different kinds. Device memory is left out, so that the direct map never gives a
/// cacheable alias to a device.
pub fn ram_ranges(regions: &[MemoryRegion]) -> impl Iterator<Item = (u64, u64)> + '_ {
    let mut ram = regions.iter().filter(|r| r.kind.is_ram()).peekable();
    core::iter::from_fn(move || {
        let first = ram.next()?;
        let mut end = first.end();
        while let Some(next) = ram.next_if(|r| r.start == end) {
            end = next.end();
        }
        Some((first.start, end))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_freshly_built_boot_info_is_valid() {
        assert_eq!(BootInfo::EMPTY.validate(), Ok(()));
    }

    #[test]
    fn a_partition_is_the_same_after_being_sent() {
        let id = core::array::from_fn(|index| index as u8 + 1);
        let partition = BootPartition::new(7, id, 1 << 40, 1 << 50);
        let numbers = partition.to_numbers();
        assert_eq!(numbers, [7, 0x0807_0605_0403_0201, 0x100f_0e0d_0c0b_0a09, 1 << 40, 1 << 50]);
        assert_eq!(BootPartition::from_numbers(numbers), Some(partition));
        assert_eq!(BootPartition::from_numbers([1 << 32, 0, 0, 0, 0]), None);
        assert_eq!(BootPartition::NONE.to_numbers(), [0; 5]);
    }

    #[test]
    fn a_loader_from_another_version_is_rejected() {
        let info = BootInfo { version: 99, ..BootInfo::EMPTY };
        assert_eq!(info.validate(), Err(BootInfoError::VersionMismatch { found: 99 }));
        let info = BootInfo { size: 8, ..BootInfo::EMPTY };
        assert_eq!(info.validate(), Err(BootInfoError::SizeMismatch { found: 8 }));
        let info = BootInfo { magic: 0, ..BootInfo::EMPTY };
        assert_eq!(info.validate(), Err(BootInfoError::BadMagic));
    }

    #[test]
    fn only_a_framebuffer_that_makes_sense_is_used() {
        let good = Framebuffer {
            addr: 0x8000_0000,
            width: 1366,
            height: 768,
            stride: 1376,
            format: PixelFormat::BLUE_GREEN_RED,
        };
        assert!(good.is_usable());
        assert_eq!(good.size_in_bytes(), 1376 * 768 * 4);
        assert!(!Framebuffer::NONE.is_usable());
        assert!(!Framebuffer { addr: 0, ..good }.is_usable());
        assert!(!Framebuffer { addr: 0x8000_0010, ..good }.is_usable());
        assert!(!Framebuffer { width: 0, ..good }.is_usable());
        assert!(!Framebuffer { height: 0, ..good }.is_usable());
        assert!(!Framebuffer { stride: 1365, ..good }.is_usable());
        assert!(!Framebuffer { format: PixelFormat(3), ..good }.is_usable());
        // Would reach the kernel image.
        assert!(!Framebuffer { height: u32::MAX, stride: u32::MAX, ..good }.is_usable());
    }

    #[test]
    fn colours_are_stored_in_the_order_the_screen_expects() {
        assert_eq!(PixelFormat::RED_GREEN_BLUE.encode(0x11_2233).to_le_bytes(), [0x11, 0x22, 0x33, 0]);
        assert_eq!(PixelFormat::BLUE_GREEN_RED.encode(0x11_2233).to_le_bytes(), [0x33, 0x22, 0x11, 0]);
    }

    #[test]
    fn unknown_memory_kinds_are_not_treated_as_ram() {
        assert!(MemoryKind::USABLE.is_ram() && MemoryKind::FIRMWARE.is_ram());
        assert!(!MemoryKind::RESERVED.is_ram() && !MemoryKind(0).is_ram() && !MemoryKind(77).is_ram());
    }

    #[test]
    fn ram_ranges_join_kinds_but_skip_devices_and_holes() {
        let map = [
            MemoryRegion::new(0, 3, MemoryKind::USABLE),
            MemoryRegion::new(0x3000, 2, MemoryKind::BOOT_DATA),
            MemoryRegion::new(0x5000, 1, MemoryKind::RESERVED),
            MemoryRegion::new(0x6000, 1, MemoryKind::USABLE),
            MemoryRegion::new(0x9000, 1, MemoryKind::BOOT_DATA),
        ];
        assert!(ram_ranges(&map).eq([(0, 0x5000), (0x6000, 0x7000), (0x9000, 0xa000)]));
    }
}
