//! What the loader hands to the kernel.
//!
//! At kernel entry the CPU is in 64-bit mode with interrupts off, `rdi` holds the
//! direct-map address of a [`BootInfo`], and these mappings exist:
//! - all RAM at [`DIRECT_MAP_BASE`], writable and not executable;
//! - the kernel image at its link address, with the permissions of each ELF segment;
//! - the loader's last code page at its physical address, only so that the switch works.
//!
//! Nothing else is mapped. The GDT and IDT registers still point to firmware tables
//! that are no longer reachable: the kernel must load its own before any interrupt.

/// Virtual address where physical address 0 appears.
pub const DIRECT_MAP_BASE: u64 = 0xffff_8000_0000_0000;
/// Lowest address the kernel image may be linked at (top 2 GiB, `code-model=kernel`).
pub const KERNEL_BASE: u64 = 0xffff_ffff_8000_0000;
pub const PAGE_SIZE: u64 = 4096;

pub const MAGIC: u64 = u64::from_le_bytes(*b"ALISIOBT");
/// Bumped on every incompatible change; loader and kernel must match exactly.
pub const VERSION: u32 = 1;

/// `len` elements at physical address `addr`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct PhysSlice {
    pub addr: u64,
    pub len: u64,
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootInfoError {
    BadMagic,
    VersionMismatch { found: u32 },
    SizeMismatch { found: u32 },
}

impl BootInfo {
    pub const fn new(memory_map: PhysSlice, cmdline: PhysSlice, kernel_image: PhysSlice) -> Self {
        Self {
            magic: MAGIC,
            version: VERSION,
            size: size_of::<Self>() as u32,
            memory_map,
            cmdline,
            kernel_image,
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: PhysSlice = PhysSlice { addr: 0, len: 0 };

    #[test]
    fn a_freshly_built_boot_info_is_valid() {
        assert_eq!(BootInfo::new(EMPTY, EMPTY, EMPTY).validate(), Ok(()));
    }

    #[test]
    fn a_loader_from_another_version_is_rejected() {
        let info = BootInfo { version: 99, ..BootInfo::new(EMPTY, EMPTY, EMPTY) };
        assert_eq!(info.validate(), Err(BootInfoError::VersionMismatch { found: 99 }));
        let info = BootInfo { size: 8, ..BootInfo::new(EMPTY, EMPTY, EMPTY) };
        assert_eq!(info.validate(), Err(BootInfoError::SizeMismatch { found: 8 }));
        let info = BootInfo { magic: 0, ..BootInfo::new(EMPTY, EMPTY, EMPTY) };
        assert_eq!(info.validate(), Err(BootInfoError::BadMagic));
    }

    #[test]
    fn unknown_memory_kinds_are_not_treated_as_ram() {
        assert!(MemoryKind::USABLE.is_ram() && MemoryKind::FIRMWARE.is_ram());
        assert!(!MemoryKind::RESERVED.is_ram() && !MemoryKind(0).is_ram() && !MemoryKind(77).is_ram());
    }
}
