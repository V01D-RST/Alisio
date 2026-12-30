//! The memory of a program. The lower half of its page tables is its own, and the upper half is
//! the kernel's: all of it, or only what `alisio_arch::gateway` needs, if there is a CPU that
//! would let programs read what it says that they cannot.
//!
//! What is not there is always an entry with a 0. Some CPUs, the same ones, look for its address
//! in their cache before they see that it is not valid ("L1TF" in docs.kernel.org), but nothing
//! is ever kept in the first page of the memory.
//!
//! The kernel never uses the addresses that a program gives it. It looks up what is there, and
//! goes to that memory by its own way.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::hint::spin_loop;
use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering, fence};

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::{ADDRESSES, Error, Rights};
use alisio_arch::cpu;
use alisio_kcore::regions::{Region, Regions};
use alisio_kcore::waits::Word;
use alisio_paging::{Access, Caching, LARGE_PAGE_SIZE, MapError, find, for_each_table};

use crate::lock::Lock;
use crate::memory::{self, HALF, Room, direct_map, free_page};
use crate::once::Once;
use crate::{cpus, crash, interrupts};

/// What all the spaces have in their upper half.
struct KernelSide {
    /// Tables to copy it from.
    root: u64,
    is_hidden: bool,
}

static KERNEL_SIDE: Once<KernelSide> = Once::new();

/// Decides what programs have of the kernel in their tables. Only once, when all the CPUs have
/// started.
pub fn prepare(hide_kernel: bool) -> Result<(), MapError> {
    let root = if hide_kernel { smallest_kernel()? } else { memory::kernel_root() };
    if !hide_kernel {
        memory::share_kernel()?;
    }
    KERNEL_SIDE.set(KernelSide { root, is_hidden: hide_kernel });
    Ok(())
}

pub fn is_kernel_hidden() -> bool {
    KERNEL_SIDE.get().is_some_and(|side| side.is_hidden)
}

/// The pages that must be there even when the kernel is hidden.
pub fn necessary_pages() -> impl Iterator<Item = u64> {
    let entry_points = memory::entry_points().step_by(PAGE_SIZE as usize);
    let gateways = cpus::working().map(|cpu| cpu.gateway.load(Ordering::Relaxed));
    entry_points.chain([crash::interrupt_descriptors()]).chain(gateways)
}

/// Tables with nothing but [`necessary_pages`], as they are in the kernel's.
fn smallest_kernel() -> Result<u64, MapError> {
    let root = new_root(None)?;
    for address in necessary_pages() {
        // SAFETY: nobody frees the kernel's tables.
        let page = unsafe { find(memory::kernel_root(), direct_map, address) }.expect("the kernel uses it");
        let phys = page.phys + (address - page.virt);
        // SAFETY: only this function has the root.
        unsafe { memory::change_tables(root, |tables| tables.map(address, phys, PAGE_SIZE, page.access))? };
    }
    Ok(root)
}

/// A new root, with the upper half of another one.
fn new_root(kernel_side: Option<u64>) -> Result<u64, MapError> {
    let root = Room::new(1).ok_or(MapError::OutOfMemory)?.take_page();
    if let Some(source) = kernel_side {
        // SAFETY: both are tables, and the new one is only ours. The kernel has finished with
        // the upper half of the other one.
        unsafe { direct_map(root).add(HALF).copy_from_nonoverlapping(direct_map(source).add(HALF), HALF) };
    }
    Ok(root)
}

/// Memory that programs can use, once it is in a space. It can be in several at once.
pub struct Memory {
    /// Never repeated, unlike the pages.
    id: u64,
    /// Physical addresses. They do not change while this exists.
    pages: Vec<u64>,
}

impl Memory {
    /// The list of its pages must fit in the largest block that there is.
    pub const MAX_SIZE: u64 = (2 << 20) / size_of::<u64>() as u64 * PAGE_SIZE;

    /// Full of zeros. `size` must be a multiple of the size of a page.
    pub fn new(size: u64) -> Result<Self, Error> {
        if size > Self::MAX_SIZE {
            return Err(Error::OUT_OF_MEMORY);
        }
        assert!(size.is_multiple_of(PAGE_SIZE));
        let count = size / PAGE_SIZE;
        let mut room = Room::new(count).ok_or(Error::OUT_OF_MEMORY)?;
        let mut pages = Vec::new();
        pages.try_reserve_exact(count as usize).map_err(|_| Error::OUT_OF_MEMORY)?;
        pages.extend((0..count).map(|_| room.take_page()));
        static LAST: AtomicU64 = AtomicU64::new(0);
        Ok(Self { id: LAST.fetch_add(1, Ordering::Relaxed) + 1, pages })
    }

    pub fn size(&self) -> u64 {
        self.pages.len() as u64 * PAGE_SIZE
    }

    /// Writes at the beginning, before any program has it.
    pub fn fill(&mut self, contents: &[u8]) {
        assert!(contents.len() as u64 <= self.size());
        for (page, part) in self.pages.iter().zip(contents.chunks(PAGE_SIZE as usize)) {
            // SAFETY: the page is RAM, in the direct map, and only ours.
            unsafe { direct_map(*page).cast::<u8>().copy_from_nonoverlapping(part.as_ptr(), part.len()) };
        }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // No space has it, and no CPU remembers that one had: see `Space::unmap`.
        self.pages.drain(..).for_each(free_page);
    }
}

pub struct Space {
    root: u64,
    /// Not repeated, unlike the root.
    id: u64,
    /// The tables have the same, or for a moment less. Whoever holds the lock can change them.
    regions: Lock<Regions<Mapped>>,
}

#[derive(Clone)]
struct Mapped {
    memory: Arc<Memory>,
    access: Access,
}

/// The most that is changed at once, with interrupts off: what a single table reaches.
const STEP: u64 = LARGE_PAGE_SIZE;

/// What a program can ask for: pages, some of them, and all within reach.
fn check(addresses: &Range<u64>) -> Result<(), Error> {
    if !(addresses.start | addresses.end).is_multiple_of(PAGE_SIZE) || addresses.is_empty() {
        return Err(Error::BAD_ARGUMENT);
    }
    let is_within = ADDRESSES.start <= addresses.start && addresses.end <= ADDRESSES.end;
    if is_within { Ok(()) } else { Err(Error::BAD_ADDRESS) }
}

impl Space {
    /// After [`prepare`].
    pub fn new() -> Result<Self, Error> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let root = Self::new_root()?;
        let id = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(Self { root, id, regions: Lock::new(Regions::default()) })
    }

    /// A root for page tables of programs, with nothing but what they all have of the kernel.
    pub fn new_root() -> Result<u64, Error> {
        let side = KERNEL_SIDE.get().expect("programs cannot run yet");
        new_root(Some(side.root)).map_err(|_| Error::OUT_OF_MEMORY)
    }

    /// One of the entries of the root for programs, or 0. Once it has something, it never changes: only
    /// when this is dropped are the tables below it free.
    pub fn root_entry(&self, entry: usize) -> u64 {
        assert!(entry < HALF, "it is of the kernel");
        // SAFETY: it is within the table, which exists while this does. Another CPU could be writing
        // it, all at once.
        unsafe { direct_map(self.root).add(entry).read_volatile() }
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Lets the program see a part of `memory`, from `offset`, at some addresses where there is
    /// nothing. `rights` are what it can do there.
    pub fn map(
        &self,
        addresses: Range<u64>,
        memory: &Arc<Memory>,
        offset: u64,
        rights: Rights,
    ) -> Result<(), Error> {
        let (writable, executable) = (rights.include(Rights::WRITE), rights.include(Rights::EXECUTE));
        // Code that can change is what an attacker looks for.
        if !rights.include(Rights::READ) || writable && executable {
            return Err(Error::BAD_ARGUMENT);
        }
        check(&addresses)?;
        let size = addresses.end - addresses.start;
        let is_within = offset.checked_add(size).is_some_and(|end| end <= memory.size());
        if !is_within || !offset.is_multiple_of(PAGE_SIZE) {
            return Err(Error::BAD_ARGUMENT);
        }
        let access = Access { user: true, writable, executable, caching: Caching::Normal };
        // One table for each step, and a few for all of them.
        let _room = Room::new(size / STEP + Room::SMALL).ok_or(Error::OUT_OF_MEMORY)?;
        let object = Mapped { memory: memory.clone(), access };
        self.regions.lock().insert(Region { addresses: addresses.clone(), offset, object })?;
        for start in addresses.clone().step_by(STEP as usize) {
            if let Err(e) = self.fill_tables(start..addresses.end.min(start + STEP)) {
                self.unmap(addresses)?;
                return Err(e);
            }
        }
        Ok(())
    }

    /// Adds to the tables what the regions say that there is. If another thread changes them at
    /// the same time, the last one decides.
    fn fill_tables(&self, addresses: Range<u64>) -> Result<(), Error> {
        let regions = self.regions.lock();
        // SAFETY: the lock protects them, and the CPUs that use them do not remember that
        // something was missing.
        let result = unsafe {
            memory::change_tables(self.root, |tables| {
                for address in addresses.step_by(PAGE_SIZE as usize) {
                    let Some(region) = regions.find(address) else { continue };
                    let Mapped { memory, access } = &region.object;
                    let page = memory.pages[(region.offset_of(address) / PAGE_SIZE) as usize];
                    match tables.map(address, page, PAGE_SIZE, *access) {
                        // What is there is of the same region: both change together.
                        Ok(()) | Err(MapError::Conflict) => (),
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            })
        };
        result.map_err(|_| Error::OUT_OF_MEMORY)
    }

    /// Removes whatever there is in those addresses. When it returns, no thread can use it any
    /// more, on any CPU. It waits for them, so nothing can be locked.
    pub fn unmap(&self, addresses: Range<u64>) -> Result<(), Error> {
        check(&addresses)?;
        let room = Room::new(Room::SMALL);
        loop {
            let mut regions = self.regions.lock();
            let Some(part) = regions.take(addresses.clone(), STEP, room.is_some())? else { return Ok(()) };
            let Range { start, end } = part.addresses;
            // SAFETY: the lock protects the tables, and the memory is not free until the CPUs
            // forget that it was there.
            let result =
                unsafe { memory::change_tables(self.root, |tables| tables.unmap(start, end - start)) };
            result.expect("there are only small pages");
            drop(regions);
            self.make_cpus_forget();
            drop(part);
        }
    }

    /// Returns when no CPU remembers what the tables said before (Intel SDM vol. 3A, 5.10.5).
    fn make_cpus_forget(&self) {
        // Either a CPU that is arriving at this space sees the change in the tables, or this sees
        // that it has arrived. The other half is in `Presence::arrive`.
        fence(Ordering::SeqCst);
        let interrupts_were_on = cpu::disable_interrupts();
        assert!(interrupts_were_on, "another CPU could be waiting for this one");
        let this = cpus::current();
        let has_seen = |cpu: &&cpus::PerCpu| {
            cpu.last_spaces.iter().any(|space| space.load(Ordering::Relaxed) == self.id)
        };
        for cpu in cpus::working().filter(has_seen) {
            cpu.forget_asked.fetch_add(1, Ordering::SeqCst);
            if cpu.number == this.number {
                forget_tables_here();
            } else {
                interrupts::forget_tables(cpu.apic_id());
            }
        }
        // SAFETY: they were on.
        unsafe { cpu::enable_interrupts() };
        // What others ask for meanwhile does not take long either.
        for cpu in cpus::working() {
            let asked = cpu.forget_asked.load(Ordering::Relaxed);
            while cpu.forget_done.load(Ordering::Acquire) < asked {
                spin_loop();
            }
        }
    }

    /// Copies what the program has at `address`.
    pub fn read(&self, address: u64, into: &mut [u8]) -> Result<(), Error> {
        self.for_each_part(address, into.len(), Rights::READ, |memory, part| {
            // SAFETY: it is memory of a program, which stays while this uses it. Another CPU
            // could be writing there: nothing depends on what this reads.
            unsafe { into[part.clone()].as_mut_ptr().copy_from_nonoverlapping(memory, part.len()) };
        })
    }

    /// Writes where the program could.
    pub fn write(&self, address: u64, from: &[u8]) -> Result<(), Error> {
        self.for_each_part(address, from.len(), Rights::WRITE, |memory, part| {
            // SAFETY: it is memory of a program, which stays while this uses it, and where the
            // program can write at any moment.
            unsafe { memory.copy_from_nonoverlapping(from[part.clone()].as_ptr(), part.len()) };
        })
    }

    /// Whether [`Self::write`] could write there now.
    pub fn check_writable(&self, address: u64, len: usize) -> Result<(), Error> {
        self.for_each_part(address, len, Rights::WRITE, |_, _| ())
    }

    /// Which memory the program sees at `address`, where it can read, and its physical address.
    /// That one is good while somebody has the memory.
    pub fn find_word(&self, address: u64) -> Result<(Word, u64, Arc<Memory>), Error> {
        if !ADDRESSES.contains(&address) {
            return Err(Error::BAD_ADDRESS);
        }
        let regions = self.regions.lock();
        let region = regions.find(address).ok_or(Error::BAD_ADDRESS)?;
        // As in `for_each_part`.
        cpu::wait_for_checks();
        let (offset, memory) = (region.offset_of(address), &region.object.memory);
        let place = memory.pages[(offset / PAGE_SIZE) as usize] + offset % PAGE_SIZE;
        Ok((Word { memory: memory.id, offset }, place, memory.clone()))
    }

    /// Goes through memory of the program, page by page: where the kernel sees it, and which
    /// part of the whole it is. `needed` is what the program must be able to do there.
    fn for_each_part(
        &self,
        address: u64,
        len: usize,
        needed: Rights,
        mut visit: impl FnMut(*mut u8, Range<usize>),
    ) -> Result<(), Error> {
        let end = address.checked_add(len as u64).ok_or(Error::BAD_ADDRESS)?;
        if address < ADDRESSES.start || end > ADDRESSES.end {
            return Err(Error::BAD_ADDRESS);
        }
        let mut done = 0;
        while done < len {
            let address = address + done as u64;
            // Until the lock is released, nobody can free it.
            let regions = self.regions.lock();
            let region = regions.find(address).ok_or(Error::BAD_ADDRESS)?;
            if needed.include(Rights::WRITE) && !region.object.access.writable {
                return Err(Error::BAD_ADDRESS);
            }
            // Otherwise the CPU could go on for a moment with a region that does not have it.
            cpu::wait_for_checks();
            let offset = region.offset_of(address);
            let page = region.object.memory.pages[(offset / PAGE_SIZE) as usize];
            let within = offset % PAGE_SIZE;
            let part = done..len.min(done + (PAGE_SIZE - within) as usize);
            done = part.end;
            visit(direct_map(page + within).cast(), part);
        }
        Ok(())
    }

    /// Checks that the tables have what the regions say, and nothing else. Returns how many pages.
    /// Nobody can be changing it.
    #[cfg(feature = "qemu")]
    pub fn check_tables(&self) -> usize {
        let regions = self.regions.lock();
        let mut count = 0;
        let mut visit = |page: alisio_paging::Page| {
            if page.virt >= 1 << 47 {
                return;
            }
            let region = regions.find(page.virt).expect("nothing says that it should be there");
            let Mapped { memory, access } = &region.object;
            let phys = memory.pages[(region.offset_of(page.virt) / PAGE_SIZE) as usize];
            assert_eq!((page.phys, page.size, page.access), (phys, PAGE_SIZE, *access));
            count += 1;
        };
        // SAFETY: the lock protects them.
        unsafe { alisio_paging::for_each_page(self.root, direct_map, &mut visit) };
        assert_eq!(count as u64 * PAGE_SIZE, regions.total(), "something is missing");
        count
    }

    /// Writes even where the program cannot.
    #[cfg(feature = "qemu")]
    pub fn fill(&self, address: u64, with: &[u8]) -> Result<(), Error> {
        self.for_each_part(address, with.len(), Rights::READ, |memory, part| {
            // SAFETY: as in `read`.
            unsafe { memory.copy_from_nonoverlapping(with[part.clone()].as_ptr(), part.len()) };
        })
    }
}

/// What this CPU remembers of the page tables goes away. Interrupts must be off.
pub fn forget_tables_here() {
    let this = cpus::current();
    // Only what was asked for before this forgets.
    let asked = this.forget_asked.load(Ordering::SeqCst);
    // SAFETY: they are the ones that it was using. With the kernel hidden they are the kernel's,
    // and those of the program are forgotten when it goes back to it.
    unsafe { cpu::use_page_tables(cpu::page_tables()) };
    this.forget_done.store(asked, Ordering::Release);
}

impl Drop for Space {
    fn drop(&mut self) {
        assert_ne!(cpu::page_tables(), self.root, "it is still in use");
        // SAFETY: threads leave the space before they drop it, and the tables that the CPUs
        // remember are forgotten with each change. Each one is freed after the last time it is
        // read. The memory goes afterwards, with the regions.
        unsafe {
            direct_map(self.root).add(HALF).write_bytes(0, HALF);
            for_each_table(self.root, direct_map, &mut free_page);
        }
    }
}
