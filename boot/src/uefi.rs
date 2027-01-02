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

//! The few UEFI interfaces the loader needs, straight from the UEFI 2.10 specification.
//!
//! There is deliberately no binding for raw disk access, nor for any runtime service other than
//! reading a firmware variable: the loader has no way to write one, or anything on a disk that is
//! not a file.

use core::ffi::c_void;
use core::fmt;
use core::mem::offset_of;

pub type Handle = *mut c_void;

/// `EFI_STATUS`; error codes have the top bit set (appendix D).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct Status(pub usize);

impl Status {
    const ERROR: usize = 1 << (usize::BITS - 1);
    pub const LOAD_ERROR: Self = Self(Self::ERROR | 1);
    pub const BUFFER_TOO_SMALL: Self = Self(Self::ERROR | 5);
    pub const NOT_READY: Self = Self(Self::ERROR | 6);
    pub const VOLUME_FULL: Self = Self(Self::ERROR | 11);
    pub const NOT_FOUND: Self = Self(Self::ERROR | 14);

    pub fn ok(self) -> Result<(), Self> {
        if self.0 & Self::ERROR == 0 { Ok(()) } else { Err(self) }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UEFI error {}", self.0 & !Self::ERROR)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Guid(u32, u16, u16, [u8; 8]);

/// 9.1.1
pub const LOADED_IMAGE_PROTOCOL: Guid =
    Guid(0x5b1b31a1, 0x9562, 0x11d2, [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
/// 13.4.1
pub const SIMPLE_FILE_SYSTEM_PROTOCOL: Guid =
    Guid(0x964e5b22, 0x6459, 0x11d2, [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
/// 13.5.16
pub const FILE_INFO: Guid =
    Guid(0x09576e92, 0x6d3f, 0x11d2, [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);

/// 10.2
pub const DEVICE_PATH_PROTOCOL: Guid =
    Guid(0x09576e91, 0x6d3f, 0x11d2, [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
/// 4.6
pub const ACPI_20_TABLE: Guid =
    Guid(0x8868e871, 0xe4f1, 0x11d3, [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81]);

/// Vendor of [`MEMORY_OVERWRITE_REQUEST`]. TCG PC Client Platform Reset Attack Mitigation
/// Specification 1.2 rev. 10, 4.1.
pub const MEMORY_OVERWRITE_VENDOR: Guid =
    Guid(0xe20939be, 0x32d4, 0x41be, [0xa1, 0x50, 0x89, 0x7f, 0x85, 0xd4, 0x98, 0x29]);
/// Variable of one byte. If bit 0 is set, the firmware erases the RAM in the next start, and then
/// clears the bit: a system sets it while it has secrets in RAM.
pub const MEMORY_OVERWRITE_REQUEST: &str = "MemoryOverwriteRequestControl";

/// 12.9.2
pub const GRAPHICS_OUTPUT_PROTOCOL: Guid =
    Guid(0x9042a9de, 0x23dc, 0x4a38, [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a]);

/// 4.2.1
#[repr(C)]
struct TableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

/// 4.3.1
#[repr(C)]
pub struct SystemTable {
    header: TableHeader,
    _firmware_vendor: *const u16,
    _firmware_revision: u32,
    _console_in_handle: Handle,
    pub console_in: *mut TextInput,
    pub console_out_handle: Handle,
    pub console_out: *mut TextOutput,
    _standard_error: [usize; 2],
    pub runtime_services: *const RuntimeServices,
    pub boot_services: *const BootServices,
    pub table_count: usize,
    pub tables: *const ConfigurationTable,
}

impl SystemTable {
    pub fn has_valid_signature(&self) -> bool {
        self.header.signature == 0x5453_5953_2049_4249
    }
}

/// 4.6
#[repr(C)]
pub struct ConfigurationTable {
    pub guid: Guid,
    pub table: *const c_void,
}

/// 4.4.1. Services the loader does not use are padding.
#[repr(C)]
pub struct BootServices {
    _header: TableHeader,
    _task_priority: [usize; 2],
    pub allocate_pages:
        unsafe extern "efiapi" fn(kind: u32, memory: u32, pages: usize, address: *mut u64) -> Status,
    pub free_pages: unsafe extern "efiapi" fn(address: u64, pages: usize) -> Status,
    pub get_memory_map: unsafe extern "efiapi" fn(
        size: *mut usize,
        map: *mut c_void,
        key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> Status,
    _pool: [usize; 2],
    _events: [usize; 6],
    _install_protocol: [usize; 3],
    pub handle_protocol: unsafe extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status,
    _reserved_and_notify: [usize; 2],
    pub locate_handle: unsafe extern "efiapi" fn(
        search_type: u32,
        protocol: *const Guid,
        search_key: *const c_void,
        buffer_size: *mut usize,
        buffer: *mut Handle,
    ) -> Status,
    _protocols_and_images: [usize; 6],
    pub exit_boot_services: unsafe extern "efiapi" fn(image: Handle, map_key: usize) -> Status,
    _monotonic_count: usize,
    pub stall: unsafe extern "efiapi" fn(microseconds: usize) -> Status,
    pub set_watchdog_timer:
        unsafe extern "efiapi" fn(seconds: usize, code: u64, data_size: usize, data: *const u16) -> Status,
}

/// 4.5.1, up to the only service used. The one that writes variables comes later.
#[repr(C)]
pub struct RuntimeServices {
    _header: TableHeader,
    _time: [usize; 4],
    _virtual_memory: [usize; 2],
    /// 8.2.1
    pub get_variable: unsafe extern "efiapi" fn(
        name: *const u16,
        vendor: *const Guid,
        attributes: *mut u32,
        size: *mut usize,
        data: *mut c_void,
    ) -> Status,
}

// Field order checked against section 4.4.1: a 24-byte header, then 8-byte pointers.
const _: () = {
    assert!(offset_of!(SystemTable, console_in) == 48);
    assert!(offset_of!(SystemTable, console_out) == 64);
    assert!(offset_of!(SystemTable, runtime_services) == 88);
    assert!(offset_of!(SystemTable, boot_services) == 96);
    assert!(offset_of!(SystemTable, tables) == 112);
    assert!(offset_of!(BootServices, allocate_pages) == 24 + 8 * 2);
    assert!(offset_of!(BootServices, get_memory_map) == 24 + 8 * 4);
    assert!(offset_of!(BootServices, handle_protocol) == 24 + 8 * 16);
    assert!(offset_of!(BootServices, locate_handle) == 24 + 8 * 19);
    assert!(offset_of!(BootServices, exit_boot_services) == 24 + 8 * 26);
    assert!(offset_of!(BootServices, stall) == 24 + 8 * 28);
    assert!(offset_of!(BootServices, set_watchdog_timer) == 24 + 8 * 29);
    assert!(offset_of!(RuntimeServices, get_variable) == 24 + 8 * 6);
};

/// `AllocateAnyPages`, `AllocateAddress` and `EfiLoaderData` (7.2.1).
pub const ALLOCATE_ANY_PAGES: u32 = 0;
pub const ALLOCATE_ADDRESS: u32 = 2;
pub const LOADER_DATA: u32 = 2;

/// `ByProtocol` (7.3.6).
pub const SEARCH_BY_PROTOCOL: u32 = 2;

/// 7.2.3. The firmware may use a larger stride than this structure.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct MemoryDescriptor {
    pub kind: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub pages: u64,
    pub attributes: u64,
}

/// 12.3.1
#[repr(C)]
pub struct TextInput {
    pub reset: unsafe extern "efiapi" fn(*mut TextInput, extended_verification: bool) -> Status,
    pub read_key: unsafe extern "efiapi" fn(*mut TextInput, key: *mut [u16; 2]) -> Status,
}

/// 12.4.1
#[repr(C)]
pub struct TextOutput {
    _reset: usize,
    pub output_string: unsafe extern "efiapi" fn(*mut TextOutput, *const u16) -> Status,
}

/// 12.9.2, as are the next two.
#[repr(C)]
pub struct GraphicsOutput {
    _functions: [usize; 3],
    pub mode: *const GraphicsMode,
}

#[repr(C)]
pub struct GraphicsMode {
    _max_mode: u32,
    _mode: u32,
    pub info: *const GraphicsModeInformation,
    _size_of_info: usize,
    pub frame_buffer_base: u64,
    pub frame_buffer_size: usize,
}

#[repr(C)]
pub struct GraphicsModeInformation {
    _version: u32,
    pub horizontal_resolution: u32,
    pub vertical_resolution: u32,
    pub pixel_format: u32,
    _pixel_information: [u32; 4],
    pub pixels_per_scan_line: u32,
}

/// 9.1.1, up to the only field used.
#[repr(C)]
pub struct LoadedImage {
    _revision: u32,
    _parent: Handle,
    _system_table: *const c_void,
    pub device: Handle,
}

/// 13.4.1
#[repr(C)]
pub struct SimpleFileSystem {
    _revision: u64,
    pub open_volume: unsafe extern "efiapi" fn(*mut SimpleFileSystem, *mut *mut File) -> Status,
}

/// 13.5.1
#[repr(C)]
pub struct File {
    _revision: u64,
    pub open: unsafe extern "efiapi" fn(
        *mut File,
        *mut *mut File,
        *const u16,
        mode: u64,
        attributes: u64,
    ) -> Status,
    pub close: unsafe extern "efiapi" fn(*mut File) -> Status,
    /// Also closes the file.
    pub delete: unsafe extern "efiapi" fn(*mut File) -> Status,
    pub read: unsafe extern "efiapi" fn(*mut File, size: *mut usize, buffer: *mut c_void) -> Status,
    pub write: unsafe extern "efiapi" fn(*mut File, size: *mut usize, buffer: *const c_void) -> Status,
    _position: [usize; 2],
    pub get_info:
        unsafe extern "efiapi" fn(*mut File, *const Guid, size: *mut usize, buffer: *mut c_void) -> Status,
    _set_info: usize,
    pub flush: unsafe extern "efiapi" fn(*mut File) -> Status,
}

/// 13.5.2. Creating also requires reading and writing.
pub const FILE_MODE_READ: u64 = 1;
pub const FILE_MODE_WRITE: u64 = 2;
pub const FILE_MODE_CREATE: u64 = 1 << 63;
