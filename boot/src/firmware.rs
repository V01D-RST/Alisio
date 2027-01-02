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

//! Safe wrappers over the UEFI boot services the loader uses.

use core::ffi::c_void;
use core::fmt::{self, Write};
use core::ptr::null_mut;
use core::slice;

use alisio_abi::boot::{BootPartition, Framebuffer, PAGE_SIZE, PixelFormat};
use alisio_boot::device_path;

use crate::uefi::*;

/// Access to the firmware while boot services are running.
#[derive(Clone, Copy)]
pub struct Firmware<'a> {
    image: Handle,
    system: &'a SystemTable,
    services: &'a BootServices,
}

/// Physical pages owned by the loader.
#[derive(Clone, Copy)]
pub struct Pages {
    pub address: u64,
    pub count: usize,
}

impl Pages {
    pub fn size(&self) -> usize {
        self.count * PAGE_SIZE as usize
    }

    pub fn as_ptr<T>(&self) -> *mut T {
        self.address as *mut T
    }
}

/// A file read into memory.
pub struct Contents {
    pages: Pages,
    len: usize,
}

impl Contents {
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: `read_file` allocated these pages, zeroed them and filled `len` bytes.
        unsafe { core::slice::from_raw_parts(self.pages.as_ptr(), self.len) }
    }
}

pub struct MemoryMap {
    pub key: usize,
    /// Bytes written by the firmware, and distance between descriptors.
    pub size: usize,
    pub stride: usize,
}

impl MemoryMap {
    /// Descriptors stored in `buffer` by [`Firmware::memory_map`].
    pub fn descriptors(&self, buffer: Pages) -> impl Iterator<Item = MemoryDescriptor> + use<> {
        let base: *const u8 = buffer.as_ptr();
        let stride = self.stride;
        // SAFETY: the firmware wrote `size` bytes of descriptors `stride` bytes apart, and
        // `memory_map` checked that the stride is no smaller than the structure.
        (0..self.size / stride)
            .map(move |i| unsafe { base.add(i * stride).cast::<MemoryDescriptor>().read_unaligned() })
    }
}

impl<'a> Firmware<'a> {
    /// # Safety
    /// The arguments must be the ones the firmware passed to the entry point, and boot
    /// services must stay available for as long as the result or a copy of it is used.
    pub unsafe fn new(image: Handle, system: *const SystemTable) -> Option<Self> {
        // SAFETY: promised by the caller.
        let system = unsafe { system.as_ref()? };
        if !system.has_valid_signature() {
            return None;
        }
        // SAFETY: the table is genuine, so its pointer is valid too.
        let services = unsafe { system.boot_services.as_ref()? };
        Some(Self { image, system, services })
    }

    /// Zeroed pages of type `EfiLoaderData`.
    pub fn allocate(&self, count: usize) -> Result<Pages, Status> {
        let mut address = 0;
        // SAFETY: plain service call with a valid output pointer.
        unsafe { (self.services.allocate_pages)(ALLOCATE_ANY_PAGES, LOADER_DATA, count, &mut address) }
            .ok()?;
        let pages = Pages { address, count };
        // SAFETY: the pages were just given to us and are identity-mapped (2.3.4).
        unsafe { core::ptr::write_bytes(pages.as_ptr::<u8>(), 0, pages.size()) };
        Ok(pages)
    }

    pub fn free(&self, contents: Contents) {
        // SAFETY: allocated by `allocate`; `contents` is consumed, so nothing borrows it.
        unsafe { self.free_pages(contents.pages) }
    }

    /// # Safety
    /// The pages must come from this type and nothing may use them again.
    pub unsafe fn free_pages(&self, pages: Pages) {
        // SAFETY: promised by the caller. A failure would only waste memory.
        let _ = unsafe { (self.services.free_pages)(pages.address, pages.count) };
    }

    /// The free pages at exactly `address`, with whatever they hold. `None` if any is in use.
    pub fn allocate_at(&self, address: u64, count: usize) -> Option<Pages> {
        let mut place = address;
        // SAFETY: plain service call with a valid pointer; it only succeeds on free RAM.
        unsafe { (self.services.allocate_pages)(ALLOCATE_ADDRESS, LOADER_DATA, count, &mut place) }
            .ok()
            .ok()?;
        Some(Pages { address, count })
    }

    /// Reads a file from the partition the loader was started from. `None` if it does not exist.
    pub fn read_file(&self, path: &str) -> Result<Option<Contents>, Status> {
        match self.open(path, FILE_MODE_READ) {
            Ok(file) => {
                // SAFETY: just opened, and not used after closing it.
                let contents = unsafe { self.read_all(file) };
                // SAFETY: as above.
                let _ = unsafe { ((*file).close)(file) };
                contents.map(Some)
            }
            Err(Status::NOT_FOUND) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Opens a file of the partition the loader was started from.
    fn open(&self, path: impl fmt::Display, mode: u64) -> Result<*mut File, Status> {
        let mut name = Utf16 { units: [0; 64], len: 0 };
        write!(name, "{path}").map_err(|_| Status::NOT_FOUND)?;
        // SAFETY: every pointer below comes from the firmware or from a live local, and
        // each call follows the prototypes in sections 7.3.9, 9.1, 13.4 and 13.5.
        unsafe {
            let volume: *mut SimpleFileSystem =
                self.protocol(self.boot_device()?, &SIMPLE_FILE_SYSTEM_PROTOCOL)?;
            let mut root = null_mut();
            ((*volume).open_volume)(volume, &mut root).ok()?;
            let mut file = null_mut();
            let opened = ((*root).open)(root, &mut file, name.units.as_ptr(), mode, 0);
            let _ = ((*root).close)(root);
            opened.ok()?;
            Ok(file)
        }
    }

    /// The partition the loader was started from.
    fn boot_device(&self) -> Result<Handle, Status> {
        // SAFETY: the interface matches the GUID and stays valid while the loader runs.
        unsafe {
            let image: *mut LoadedImage = self.protocol(self.image, &LOADED_IMAGE_PROTOCOL)?;
            Ok((*image).device)
        }
    }

    /// The partition the loader was started from, if it is on a USB drive.
    pub fn usb_drive(&self) -> Option<UsbDrive<'a>> {
        /// Longer paths than any real one are taken for garbage.
        const MAX_NODES: usize = 32;
        // SAFETY: the interface matches the GUID.
        let mut node: *const [u8; 4] =
            unsafe { self.protocol(self.boot_device().ok()?, &DEVICE_PATH_PROTOCOL).ok()? };
        let mut ended = false;
        let mut partition = BootPartition::NONE;
        let nodes = core::iter::from_fn(|| {
            if ended {
                return None;
            }
            // SAFETY: a device path is a chain of nodes, each with its length in its header,
            // until the end node (10.3.1), and nothing is read past that one.
            let [kind, sub_type, low, high] = unsafe { *node };
            let len = u16::from_le_bytes([low, high]);
            ended = kind == device_path::END_TYPE || len < 4;
            // SAFETY: as above, and they are only bytes. Nobody changes them meanwhile.
            let data = unsafe {
                slice::from_raw_parts(node.cast::<u8>().add(4), usize::from(len).saturating_sub(4))
            };
            partition = device_path::partition((kind, sub_type), data).unwrap_or(partition);
            node = node.wrapping_byte_add(usize::from(len));
            Some((kind, sub_type))
        });
        let is_it = device_path::is_usb_drive(nodes.take(MAX_NODES));
        is_it.then_some(UsbDrive { firmware: *self, partition })
    }

    /// What the firmware will do with the RAM in the next start: see [`MEMORY_OVERWRITE_REQUEST`].
    pub fn memory_overwrite_request(&self) -> Result<u8, Status> {
        let mut name = Utf16 { units: [0; 64], len: 0 };
        write!(name, "{MEMORY_OVERWRITE_REQUEST}").map_err(|_| Status::NOT_FOUND)?;
        let mut value = 0u8;
        let mut size = size_of_val(&value);
        // SAFETY: the table is genuine, and so is its pointer (4.3.1). A terminated name and a buffer
        // of the stated size (8.2.1); the attributes are optional.
        unsafe {
            ((*self.system.runtime_services).get_variable)(
                name.units.as_ptr(),
                &MEMORY_OVERWRITE_VENDOR,
                null_mut(),
                &mut size,
                (&raw mut value).cast(),
            )
        }
        .ok()?;
        Ok(value)
    }

    /// Physical address of the ACPI 2.0 root pointer, or 0.
    pub fn acpi_root(&self) -> u64 {
        // SAFETY: the firmware provides `table_count` entries (4.6).
        (0..self.system.table_count)
            .map(|i| unsafe { &*self.system.tables.add(i) })
            .find(|t| t.guid == ACPI_20_TABLE)
            .map_or(0, |t| t.table as u64)
    }

    /// The screen, in the mode the firmware chose. `None` if it cannot be drawn on directly.
    pub fn screen(&self) -> Option<Framebuffer> {
        let mut handles = [null_mut(); 32];
        let mut size = size_of_val(&handles);
        // SAFETY: a buffer of the stated size; the search key is ignored (7.3.6).
        let found = unsafe {
            (self.services.locate_handle)(
                SEARCH_BY_PROTOCOL,
                &GRAPHICS_OUTPUT_PROTOCOL,
                core::ptr::null(),
                &mut size,
                handles.as_mut_ptr(),
            )
        };
        let count = if found.ok().is_ok() { size / size_of::<Handle>() } else { 0 };
        // With several graphics cards, the one showing our messages goes first.
        core::iter::once(self.system.console_out_handle)
            .chain(handles.into_iter().take(count))
            .find_map(|handle| self.framebuffer_of(handle))
    }

    fn framebuffer_of(&self, handle: Handle) -> Option<Framebuffer> {
        // SAFETY: the interface matches the GUID; it and what it points to stay valid and
        // unchanged while we are the only ones running (12.9.2).
        let (mode, info) = unsafe {
            let graphics: *mut GraphicsOutput = self.protocol(handle, &GRAPHICS_OUTPUT_PROTOCOL).ok()?;
            let mode = (*graphics).mode.as_ref()?;
            (mode, mode.info.as_ref()?)
        };
        let format = match info.pixel_format {
            0 => PixelFormat::RED_GREEN_BLUE,
            1 => PixelFormat::BLUE_GREEN_RED,
            _ => return None, // unusual colour layouts, or no direct access at all
        };
        let screen = Framebuffer {
            addr: mode.frame_buffer_base,
            width: info.horizontal_resolution,
            height: info.vertical_resolution,
            stride: info.pixels_per_scan_line,
            format,
        };
        (screen.is_usable() && screen.size_in_bytes() <= mode.frame_buffer_size as u64).then_some(screen)
    }

    /// # Safety
    /// `T` must be the interface that `guid` identifies.
    unsafe fn protocol<T>(&self, handle: Handle, guid: &Guid) -> Result<*mut T, Status> {
        let mut interface = null_mut();
        // SAFETY: valid pointers; the firmware checks the handle.
        unsafe { (self.services.handle_protocol)(handle, guid, &mut interface) }.ok()?;
        Ok(interface.cast())
    }

    /// # Safety
    /// `file` must be an open file.
    unsafe fn read_all(&self, file: *mut File) -> Result<Contents, Status> {
        // `EFI_FILE_INFO`: `FileSize` is the second 64-bit field; the name comes at the end.
        let mut info = [0u64; 64];
        let mut size = size_of_val(&info);
        // SAFETY: open file, and a buffer of the stated size aligned for the structure.
        unsafe { ((*file).get_info)(file, &FILE_INFO, &mut size, info.as_mut_ptr().cast()) }.ok()?;
        let len = info[1] as usize;
        let pages = self.allocate(len.div_ceil(PAGE_SIZE as usize).max(1))?;
        let mut done = 0;
        while done < len {
            let mut chunk = len - done;
            // SAFETY: `done + chunk == len`, which fits in the pages.
            unsafe { ((*file).read)(file, &mut chunk, pages.as_ptr::<u8>().add(done).cast()) }.ok()?;
            if chunk == 0 {
                return Err(Status::LOAD_ERROR); // shorter than its directory entry says
            }
            done += chunk;
        }
        Ok(Contents { pages, len })
    }

    /// Bytes the current memory map needs, with room for it to grow.
    pub fn memory_map_size(&self) -> Result<usize, Status> {
        const ROOM_TO_GROW: usize = 64;
        let (mut size, mut key, mut stride, mut version) = (0, 0, 0, 0);
        // SAFETY: with size 0 the firmware writes no map, only the sizes (7.2.3).
        let status = unsafe {
            (self.services.get_memory_map)(&mut size, null_mut(), &mut key, &mut stride, &mut version)
        };
        match status {
            Status::BUFFER_TOO_SMALL => Ok(size + ROOM_TO_GROW * stride),
            other => Err(other.ok().err().unwrap_or(Status::LOAD_ERROR)),
        }
    }

    pub fn memory_map(&self, buffer: Pages) -> Result<MemoryMap, Status> {
        let (mut size, mut key, mut stride, mut version) = (buffer.size(), 0, 0, 0);
        // SAFETY: the buffer is ours and `size` is its real size.
        unsafe {
            (self.services.get_memory_map)(
                &mut size,
                buffer.as_ptr::<c_void>(),
                &mut key,
                &mut stride,
                &mut version,
            )
        }
        .ok()?;
        if stride < size_of::<MemoryDescriptor>() {
            return Err(Status::LOAD_ERROR);
        }
        Ok(MemoryMap { key, size, stride })
    }

    /// Ends boot services.
    ///
    /// # Safety
    /// On success no copy of this value may be used again. After a failure only the
    /// memory allocation services may be (7.4.6).
    pub unsafe fn exit(&self, map_key: usize) -> Result<(), Status> {
        // SAFETY: promised by the caller.
        unsafe { (self.services.exit_boot_services)(self.image, map_key) }.ok()
    }

    /// Shows `request` and waits until the user presses a key, for as long as it takes.
    pub fn ask_for_key(&mut self, request: &str) {
        let keyboard = self.system.console_in;
        if keyboard.is_null() {
            return self.pause(30);
        }
        // SAFETY: calls as in 7.5.1 and 12.3. Without the first one the firmware would
        // restart the computer after 5 minutes. The second one forgets the keys pressed
        // until now, but must not forget a quick answer.
        unsafe {
            let _ = (self.services.set_watchdog_timer)(0, 0, 0, core::ptr::null());
            let _ = ((*keyboard).reset)(keyboard, false);
            let _ = writeln!(self, "{request}");
            while ((*keyboard).read_key)(keyboard, &mut [0; 2]) == Status::NOT_READY {
                let _ = (self.services.stall)(20_000);
            }
        }
    }

    /// Leaves time to read a message before the firmware tries the next boot option.
    pub fn pause(&self, seconds: usize) {
        // SAFETY: plain service call.
        let _ = unsafe { (self.services.stall)(seconds * 1_000_000) };
    }
}

/// The right to write on the drive the loader was started from. [`Firmware::usb_drive`]
/// only gives it for USB drives: internal disks are never written.
#[derive(Clone, Copy)]
pub struct UsbDrive<'a> {
    firmware: Firmware<'a>,
    /// Which of its partitions, for the kernel.
    pub partition: BootPartition,
}

impl UsbDrive<'_> {
    pub fn exists(&self, path: impl fmt::Display) -> Result<bool, Status> {
        match self.firmware.open(path, FILE_MODE_READ) {
            Ok(file) => {
                // SAFETY: just opened, and not used again.
                let _ = unsafe { ((*file).close)(file) };
                Ok(true)
            }
            Err(Status::NOT_FOUND) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Creates a file, which must not exist, with `parts` one after another.
    pub fn create(&self, path: impl fmt::Display, parts: &[&[u8]]) -> Result<(), Status> {
        let file = self.firmware.open(path, FILE_MODE_READ | FILE_MODE_WRITE | FILE_MODE_CREATE)?;
        // SAFETY: `file` is open until the last line, and `size` is the size of `part`.
        unsafe {
            let write = |part: &&[u8]| {
                let mut size = part.len();
                ((*file).write)(file, &mut size, part.as_ptr().cast()).ok()?;
                if size == part.len() { Ok(()) } else { Err(Status::VOLUME_FULL) }
            };
            let written = parts.iter().try_for_each(write).and_then(|()| ((*file).flush)(file).ok());
            // Half a file is worse than none. It is ours: it did not exist.
            let _ = if written.is_ok() { ((*file).close)(file) } else { ((*file).delete)(file) };
            written
        }
    }
}

/// A path or a name as the firmware wants it: UTF-16 and ending in zero.
struct Utf16 {
    units: [u16; 64],
    len: usize,
}

impl Write for Utf16 {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for unit in text.encode_utf16() {
            if self.len + 1 == self.units.len() {
                return Err(fmt::Error);
            }
            self.units[self.len] = unit;
            self.len += 1;
        }
        Ok(())
    }
}

impl Write for Firmware<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let console = self.system.console_out;
        let print = |unit: u16| {
            let string = [unit, 0];
            // SAFETY: the console protocol is always present (4.3.1); the string is terminated.
            unsafe { ((*console).output_string)(console, string.as_ptr()) }.ok().map_err(|_| fmt::Error)
        };
        for unit in text.encode_utf16() {
            if unit == u16::from(b'\n') {
                print(u16::from(b'\r'))?;
            }
            print(unit)?;
        }
        Ok(())
    }
}
