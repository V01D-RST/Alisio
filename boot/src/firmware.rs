//! Safe wrappers over the UEFI boot services the loader uses.

use core::ffi::c_void;
use core::fmt::{self, Write};
use core::ptr::null_mut;

use alisio_abi::boot::{Framebuffer, PAGE_SIZE, PixelFormat};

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
        // A failure would only waste memory.
        let _ = unsafe { (self.services.free_pages)(contents.pages.address, contents.pages.count) };
    }

    /// Reads a file from the partition the loader was started from. `None` if it does not exist.
    pub fn read_file(&self, path: &str) -> Result<Option<Contents>, Status> {
        let mut name = [0u16; 64];
        for (slot, unit) in name[..63].iter_mut().zip(path.encode_utf16()) {
            *slot = unit;
        }
        // SAFETY: every pointer below comes from the firmware or from a live local, and
        // each call follows the prototypes in sections 7.3.9, 9.1, 13.4 and 13.5.
        unsafe {
            let image: *mut LoadedImage = self.protocol(self.image, &LOADED_IMAGE_PROTOCOL)?;
            let volume: *mut SimpleFileSystem =
                self.protocol((*image).device, &SIMPLE_FILE_SYSTEM_PROTOCOL)?;
            let mut root = null_mut();
            ((*volume).open_volume)(volume, &mut root).ok()?;
            let mut file = null_mut();
            let opened = ((*root).open)(root, &mut file, name.as_ptr(), FILE_MODE_READ, 0);
            let _ = ((*root).close)(root);
            if opened == Status::NOT_FOUND {
                return Ok(None);
            }
            opened.ok()?;
            let contents = self.read_all(file);
            let _ = ((*file).close)(file);
            contents.map(Some)
        }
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

    /// Leaves time to read a message before the firmware tries the next boot option.
    pub fn pause(&self, seconds: usize) {
        // SAFETY: plain service call.
        let _ = unsafe { (self.services.stall)(seconds * 1_000_000) };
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
