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

//! Alisio UEFI loader: `\EFI\BOOT\BOOTX64.EFI`.
//!
//! Reads the kernel from its own partition, maps it and all RAM, ends boot services
//! and jumps. The only thing it ever writes is the report of a crash, as a new file next
//! to the kernel, and only on a USB drive. It never writes firmware variables.
#![no_std]
#![no_main]

mod cpu;
mod crash_report;
mod firmware;
mod notes;
mod uefi;

use core::convert::Infallible;
use core::fmt::{self, Write};

use alisio_abi::boot::{
    BootInfo, BootPartition, DIRECT_MAP_BASE, FRAMEBUFFER_BASE, Framebuffer, KERNEL_BASE, MemoryRegion,
    PAGE_SIZE, PhysSlice, ram_ranges,
};
use alisio_abi::crash_log::COPIES;
use alisio_boot::memory_map::{kind_after_boot, normalize, overlaps_ram};
use alisio_elf::image::{self, ImageError, Span};
use alisio_elf::{Elf, ElfError};
use alisio_paging::{Access, Caching, FrameSource, MapError, PageTables};

use firmware::{Contents, Firmware, MemoryMap, Pages};
use notes::Notes;
use uefi::{Handle, Status, SystemTable};

const KERNEL_PATH: &str = "\\ALISIO\\KERNEL.ELF";
const CMDLINE_PATH: &str = "\\ALISIO\\CMDLINE.TXT";
const PROGRAM_PATH: &str = "\\ALISIO\\INIT.ELF";
const OTHERS_PATH: &str = "\\ALISIO\\PROGRAMS.BIN";

enum LoadError {
    Firmware(&'static str, Status),
    Unsupported(&'static str),
    Missing(&'static str),
    KernelCorrupt(ElfError),
    KernelRefused(ImageError),
    Mapping(MapError),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Firmware(what, status) => write!(f, "cannot {what}: {status}"),
            Self::Unsupported(why) => write!(f, "this computer is not supported: {why}"),
            Self::Missing(path) => write!(f, "{path} is missing"),
            Self::KernelCorrupt(e) => write!(f, "{KERNEL_PATH} is not a valid kernel: {e:?}"),
            Self::KernelRefused(e) => write!(f, "{KERNEL_PATH} is not safe to load: {e:?}"),
            Self::Mapping(e) => write!(f, "cannot build page tables: {e:?}"),
        }
    }
}

impl From<MapError> for LoadError {
    fn from(e: MapError) -> Self {
        Self::Mapping(e)
    }
}

/// Turns a firmware status into an error that says what the loader was doing.
fn doing(what: &'static str) -> impl FnOnce(Status) -> LoadError {
    move |status| LoadError::Firmware(what, status)
}

#[unsafe(no_mangle)]
extern "efiapi" fn efi_main(image: Handle, system_table: *const SystemTable) -> Status {
    let start = cpu::timestamp();
    // SAFETY: these are the entry point arguments. `load` only returns while boot services
    // are still running, so every use below is within their lifetime.
    let Some(mut firmware) = (unsafe { Firmware::new(image, system_table) }) else {
        return Status::LOAD_ERROR;
    };
    let _ = writeln!(firmware, "Alisio loader {}", env!("CARGO_PKG_VERSION"));
    let Err(error) = load(firmware, start);
    let _ = writeln!(firmware, "ALISIO CANNOT START: {error}\nNothing on this computer was changed.");
    firmware.pause(30);
    Status::LOAD_ERROR
}

/// Only returns on failure, and only before boot services have ended.
fn load(mut firmware: Firmware, loader_start: u64) -> Result<Infallible, LoadError> {
    // Before anything else takes the memory it is in.
    let mut notes = Notes::new();
    let drive = firmware.usb_drive();
    let boot_partition = drive.map_or(BootPartition::NONE, |drive| drive.partition);
    let crash_logs =
        drive.map_or([PhysSlice::EMPTY; COPIES], |drive| crash_report::recover(firmware, drive, &mut notes));
    cpu::check().map_err(LoadError::Unsupported)?;

    let read = |path, what| {
        let file = firmware.read_file(path).map_err(doing(what))?;
        file.ok_or(LoadError::Missing(path))
    };
    let file = read(KERNEL_PATH, "read the kernel")?;
    let elf = Elf::parse(file.bytes()).map_err(LoadError::KernelCorrupt)?;
    let span = image::check(&elf, KERNEL_BASE..u64::MAX).map_err(LoadError::KernelRefused)?;
    let mut tables = PageTables::new(FirmwareFrames(firmware), false)?;
    let kernel = place_kernel(firmware, &elf, span, &mut tables)?;
    let entry = elf.entry();
    firmware.free(file);

    // Whoever runs them checks them: the kernel the first one, and that one the others.
    let first_program = place_of(&read(PROGRAM_PATH, "read the first program")?);
    let other_programs = place_of(&read(OTHERS_PATH, "read the other programs")?);
    let cmdline = firmware.read_file(CMDLINE_PATH).map_err(doing("read the command line"))?;
    let cmdline = cmdline.as_ref().map_or(PhysSlice::EMPTY, place_of);

    // Allocated before the final memory map is taken, so that they appear in it.
    let raw_size = firmware.memory_map_size().map_err(doing("size the memory map"))?;
    let allocate = |bytes: usize| {
        firmware.allocate(bytes.div_ceil(PAGE_SIZE as usize)).map_err(doing("allocate memory"))
    };
    let raw_map = allocate(raw_size)?;
    let regions = allocate(raw_size)?; // our entries are smaller than the firmware's
    let info = allocate(size_of::<BootInfo>())?;
    let loader_notes = allocate(notes.bytes().len().max(1))?;
    // SAFETY: that memory is ours, and as large as this.
    unsafe {
        let start = loader_notes.as_ptr::<u8>();
        core::ptr::copy_nonoverlapping(notes.bytes().as_ptr(), start, notes.bytes().len());
    }

    let map = firmware.memory_map(raw_map).map_err(doing("read the memory map"))?;
    let known = convert(&map, raw_map, regions);
    let data = Access { user: false, writable: true, executable: false, caching: Caching::Normal };
    for (start, end) in ram_ranges(known) {
        tables.map(DIRECT_MAP_BASE + start, start, end - start, data)?;
    }
    let screen = match firmware.screen() {
        // The same memory must never be mapped both cacheable and write-combining.
        Some(s) if !overlaps_ram(known, s.addr, s.addr + s.size_in_bytes()) => {
            let size = s.size_in_bytes().next_multiple_of(PAGE_SIZE);
            tables.map(
                FRAMEBUFFER_BASE,
                s.addr,
                size,
                Access { caching: Caching::WriteCombining, ..data },
            )?;
            s
        }
        _ => {
            let _ = writeln!(firmware, "There is no screen the kernel can use");
            Framebuffer::NONE
        }
    };
    // `enter_kernel` keeps running for a few instructions after switching tables.
    let switch_page = cpu::enter_kernel as *const () as u64 / PAGE_SIZE * PAGE_SIZE;
    let code = Access { user: false, writable: false, executable: true, caching: Caching::Normal };
    tables.map(switch_page, switch_page, 2 * PAGE_SIZE, code)?;

    let acpi_root = firmware.acpi_root();
    let _ = writeln!(firmware, "Starting the kernel");
    let mut map = firmware.memory_map(raw_map).map_err(doing("read the memory map"))?;
    // SAFETY: `firmware` is not used after success. The first attempt may legitimately
    // fail if an event changed the map; then only the memory map is read again (7.4.6).
    unsafe {
        if firmware.exit(map.key).is_err() {
            match firmware.memory_map(raw_map) {
                Ok(again) if firmware.exit(again.key).is_ok() => map = again,
                // Too late to print or to return to the firmware.
                _ => cpu::halt_forever(),
            }
        }
    }

    // From here on there is no firmware.
    let count = convert(&map, raw_map, regions).len() as u64;
    let boot_info = BootInfo {
        memory_map: PhysSlice { addr: regions.address, len: count },
        cmdline,
        kernel_image: kernel,
        framebuffer: screen,
        crash_logs,
        loader_notes: PhysSlice { addr: loader_notes.address, len: notes.bytes().len() as u64 },
        acpi_root,
        first_program,
        other_programs,
        loader_start,
        boot_partition,
        ..BootInfo::EMPTY
    };
    // SAFETY: `info` is our own page, large and aligned enough. The tables map the kernel,
    // all RAM and the switch page, and `entry` was checked to be in executable code.
    unsafe {
        info.as_ptr::<BootInfo>().write(boot_info);
        cpu::enable_page_protection();
        cpu::enable_write_combining();
        cpu::enter_kernel(tables.root(), DIRECT_MAP_BASE + info.address, entry)
    }
}

/// Where the kernel finds a file. It stays there: contents are only freed on request.
fn place_of(file: &Contents) -> PhysSlice {
    let bytes = file.bytes();
    PhysSlice { addr: bytes.as_ptr() as u64, len: bytes.len() as u64 }
}

/// Copies the kernel into fresh memory and maps each segment with its own permissions.
/// Pages between segments stay unmapped: the kernel relies on that for its guard page.
fn place_kernel(
    firmware: Firmware,
    elf: &Elf,
    span: Span,
    tables: &mut PageTables<FirmwareFrames>,
) -> Result<PhysSlice, LoadError> {
    let size = span.end - span.start;
    let memory =
        firmware.allocate((size / PAGE_SIZE) as usize).map_err(doing("allocate memory for the kernel"))?;
    for segment in elf.segments().filter(|s| s.mem_size > 0) {
        let offset = segment.vaddr - span.start;
        // SAFETY: `image::check` proved that every segment lies inside `span`, and the
        // parser that `data` is no longer than the segment. The memory is already zeroed.
        unsafe {
            let target = memory.as_ptr::<u8>().add(offset as usize);
            core::ptr::copy_nonoverlapping(segment.data.as_ptr(), target, segment.data.len());
        }
        let access = Access {
            user: false,
            writable: segment.writable,
            executable: segment.executable,
            caching: Caching::Normal,
        };
        let mapped = segment.mem_size.next_multiple_of(PAGE_SIZE);
        tables.map(segment.vaddr, memory.address + offset, mapped, access)?;
    }
    Ok(PhysSlice { addr: memory.address, len: size })
}

/// Rewrites the firmware's map in the kernel's format, into `out`.
fn convert(map: &MemoryMap, raw: Pages, out: Pages) -> &'static [MemoryRegion] {
    let capacity = out.size() / size_of::<MemoryRegion>();
    // SAFETY: `out` is a zeroed allocation that is never freed, aligned to a page, and all
    // bit patterns are valid regions. Callers drop the previous result before calling again.
    let regions = unsafe { core::slice::from_raw_parts_mut(out.as_ptr::<MemoryRegion>(), capacity) };
    let mut count = 0;
    for (slot, d) in regions.iter_mut().zip(map.descriptors(raw)) {
        *slot = MemoryRegion::new(d.physical_start, d.pages, kind_after_boot(d.kind, d.attributes));
        count += 1;
    }
    let kept = normalize(&mut regions[..count]);
    &regions[..kept]
}

struct FirmwareFrames<'a>(Firmware<'a>);

// SAFETY: `allocate` returns fresh, zeroed, page-aligned and identity-mapped memory.
unsafe impl FrameSource for FirmwareFrames<'_> {
    fn zeroed_frame(&mut self) -> Option<u64> {
        self.0.allocate(1).ok().map(|pages| pages.address)
    }

    /// The same address (UEFI 2.10, 2.3.4).
    fn pointer(&self, frame: u64) -> *mut u64 {
        frame as *mut u64
    }
}

/// A panic here is a loader bug. It may happen after boot services have ended, so the
/// console cannot be trusted; stopping is the only safe reaction.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    cpu::halt_forever()
}
