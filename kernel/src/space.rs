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
#[cfg(feature = "qemu")]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::{AtomicU64, Ordering, fence};

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::{ADDRESSES, Error, Rights};
use alisio_arch::cpu;
use alisio_kcore::regions::{Region, Regions};
use alisio_kcore::waits::Word;
use alisio_paging::{Access, Caching, LARGE_PAGE_SIZE, MapError, find, for_each_table};

use crate::accounts::{self, AccountId};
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

/// A new root, with the upper half of another one. The current account pays for it.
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
    /// Physical addresses. They do not change while this exists, except when this is what a space has
    /// for itself in a region that is [`WhenCloned::Copied`]. Then nobody else has it, and they change
    /// with the lock of the space. The list itself never moves.
    pages: Vec<AtomicU64>,
    /// If it is not the normal one, they are not RAM, but of a device. Other calls cannot use them, and there
    /// can be a 0, where there is nothing.
    caching: Caching,
}

impl Memory {
    /// The list of its pages must fit in the largest block that there is.
    pub const MAX_SIZE: u64 = (2 << 20) / size_of::<u64>() as u64 * PAGE_SIZE;

    /// Full of zeros. `size` must be a multiple of the size of a page. The current account pays for it.
    pub fn new(size: u64) -> Result<Self, Error> {
        if size > Self::MAX_SIZE {
            return Err(Error::OUT_OF_MEMORY);
        }
        assert!(size.is_multiple_of(PAGE_SIZE));
        let count = size / PAGE_SIZE;
        let mut room = Room::new(count).ok_or(Error::OUT_OF_MEMORY)?;
        let mut new = Self::with_room(count)?;
        new.pages.extend((0..count).map(|_| AtomicU64::new(room.take_page())));
        Ok(new)
    }

    /// Without any page yet, but with room for the list.
    fn with_room(count: u64) -> Result<Self, Error> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let mut pages = Vec::new();
        pages.try_reserve_exact(count as usize).map_err(|_| Error::OUT_OF_MEMORY)?;
        Ok(Self { id: LAST.fetch_add(1, Ordering::Relaxed) + 1, pages, caching: Caching::Normal })
    }

    /// The registers of a device, which are not used in any other way. Some of the pages can be missing. The
    /// current account pays for the list.
    pub fn of_registers(pages: impl Iterator<Item = Option<u64>> + Clone) -> Result<Self, Error> {
        Self::of_device(pages, Caching::Uncached)
    }

    /// As [`Self::of_registers`], but what is written there can arrive later, in any order.
    pub fn of_screen(pages: impl Iterator<Item = Option<u64>> + Clone) -> Result<Self, Error> {
        Self::of_device(pages, Caching::WriteCombining)
    }

    fn of_device(pages: impl Iterator<Item = Option<u64>> + Clone, caching: Caching) -> Result<Self, Error> {
        let count = pages.clone().count() as u64;
        if count > Self::MAX_SIZE / PAGE_SIZE {
            return Err(Error::OUT_OF_MEMORY);
        }
        let mut new = Self::with_room(count)?;
        new.caching = caching;
        new.pages.extend(pages.map(|page| AtomicU64::new(page.unwrap_or(0))));
        Ok(new)
    }

    pub fn is_of_device(&self) -> bool {
        self.caching != Caching::Normal
    }

    /// Where the pages of a part of it are, which must be right.
    pub fn addresses(&self, offset: u64, size: u64) -> impl Iterator<Item = u64> {
        assert!(!self.is_of_device());
        self.part(offset, size).iter().map(|page| page.load(Ordering::Relaxed))
    }

    /// Which pages are at a part of it, which must be right.
    fn part(&self, offset: u64, size: u64) -> &[AtomicU64] {
        &self.pages[(offset / PAGE_SIZE) as usize..][..(size / PAGE_SIZE) as usize]
    }

    /// Now this also has those pages, after the ones that it had. There must be room.
    fn share(&mut self, pages: &[AtomicU64]) {
        let share = |page: &AtomicU64| {
            let page = page.load(Ordering::Relaxed);
            memory::page_users().add(page);
            AtomicU64::new(page)
        };
        self.pages.extend(pages.iter().map(share));
    }

    /// The page that has the byte at `offset`.
    fn page_at(&self, offset: u64) -> &AtomicU64 {
        &self.pages[(offset / PAGE_SIZE) as usize]
    }

    pub fn size(&self) -> u64 {
        self.pages.len() as u64 * PAGE_SIZE
    }

    /// Writes at the beginning, before any program has it.
    pub fn fill(&mut self, contents: &[u8]) {
        assert!(contents.len() as u64 <= self.size());
        for (page, part) in self.pages.iter_mut().zip(contents.chunks(PAGE_SIZE as usize)) {
            // SAFETY: the page is RAM, in the direct map, and only ours.
            unsafe {
                direct_map(*page.get_mut()).cast::<u8>().copy_from_nonoverlapping(part.as_ptr(), part.len())
            };
        }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        if self.is_of_device() {
            return;
        }
        // No space has it, and no CPU remembers that one had: see `Space::unmap`.
        self.pages.drain(..).for_each(|page| leave_page(page.into_inner()));
    }
}

/// A memory does not have that page any more. No CPU can remember that a space had it.
fn leave_page(page: u64) {
    if memory::page_users().leave(page) {
        free_page(page);
    }
}

pub struct Space {
    root: u64,
    /// Not repeated, unlike the root.
    id: u64,
    /// It pays for the tables, the regions and the pages that are copied, whoever changes them.
    account: AccountId,
    /// The tables have the same, or for a moment less. Whoever holds the lock can change them.
    regions: Lock<Regions<Mapped>>,
    /// How many times something in the tables changed that the CPUs had to forget before a page could
    /// change, and up to which of those they have forgotten. The first one grows with the lock held.
    changed: AtomicU64,
    forgotten: AtomicU64,
}

/// What [`Space::copy`] does with a region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhenCloned {
    /// Both have the same memory.
    Shared,
    /// Each one has its own. They share a page until one of them writes there.
    Copied,
    /// The new one has nothing there.
    Omitted,
    /// The new one has other memory, full of zeros.
    Zeroed,
}

#[derive(Clone)]
struct Mapped {
    memory: Arc<Memory>,
    access: Access,
    when_cloned: WhenCloned,
}

/// The CPUs remember what there was for longer. If something was done too early, there is time for a test
/// to see it.
#[cfg(feature = "qemu")]
pub static FORGET_LATE: AtomicBool = AtomicBool::new(false);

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
    /// After [`prepare`]. From here on, the current account pays for all that it needs.
    pub fn new() -> Result<Self, Error> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let root = Self::new_root()?;
        let id = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        let (account, regions) = (accounts::current(), Lock::new(Regions::default()));
        let (changed, forgotten) = (AtomicU64::new(0), AtomicU64::new(0));
        Ok(Self { root, id, account, regions, changed, forgotten })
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
        when_cloned: WhenCloned,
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
        // The rest of the spaces must not see them.
        if memory.is_of_device() && when_cloned != WhenCloned::Omitted {
            return Err(Error::BAD_ARGUMENT);
        }
        let access = Access { user: true, writable, executable, caching: memory.caching };
        accounts::under(self.account, || {
            let _room = Self::find_room(&addresses)?;
            let (memory, offset) = if when_cloned == WhenCloned::Copied {
                let mut own = Memory::with_room(size / PAGE_SIZE)?;
                own.share(memory.part(offset, size));
                (Arc::new(own), 0)
            } else {
                (memory.clone(), offset)
            };
            self.insert(Region { addresses, offset, object: Mapped { memory, access, when_cloned } })
        })
    }

    /// For what [`Self::insert`] needs.
    fn find_room(addresses: &Range<u64>) -> Result<Room, Error> {
        // One table for each step, and a few for all of them.
        let count = (addresses.end - addresses.start) / STEP + Room::SMALL;
        Room::new(count).ok_or(Error::OUT_OF_MEMORY)
    }

    /// The account of the space must be the current one.
    fn insert(&self, region: Region<Mapped>) -> Result<(), Error> {
        let addresses = region.addresses.clone();
        self.regions.lock().insert(region)?;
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
                    let Mapped { memory, access, .. } = &region.object;
                    let page = memory.page_at(region.offset_of(address)).load(Ordering::Relaxed);
                    if page == 0 {
                        continue;
                    }
                    let writable = access.writable && self.can_write(&region.object, page);
                    match tables.map(address, page, PAGE_SIZE, Access { writable, ..*access }) {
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
        accounts::under(self.account, || self.remove(&addresses))
    }

    fn remove(&self, addresses: &Range<u64>) -> Result<(), Error> {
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

    /// Removes the registers of devices, as [`Self::unmap`].
    pub fn remove_registers(&self) {
        let mut next = ADDRESSES.start;
        loop {
            let Some(region) = self.regions.lock().next_from(next) else { return };
            next = region.addresses.end;
            if region.object.memory.is_of_device() {
                self.unmap(region.addresses).expect("a whole region can always be removed");
            }
        }
    }

    /// Whether a program can write in one of the pages of a region now, if the region allows it.
    /// Otherwise [`Self::allow_write`] has something to do. The regions must be locked.
    fn can_write(&self, mapped: &Mapped, page: u64) -> bool {
        let is_own = || self.have_forgotten() && memory::page_users().is_only_one(page);
        mapped.when_cloned != WhenCloned::Copied || is_own()
    }

    /// Whether no CPU remembers what the tables said before the last change. The regions must be locked.
    fn have_forgotten(&self) -> bool {
        // After this, whatever those CPUs wrote until then is seen here.
        self.forgotten.load(Ordering::Acquire) >= self.changed.load(Ordering::Relaxed)
    }

    /// Lets the program write at `address`, if its region does. If it still shares the page with other
    /// spaces, it gets another one. It can wait for other CPUs, so nothing can be locked.
    ///
    /// Everything is in this order:
    /// - No page is copied while a CPU remembers that it could write there before [`Self::copy`]:
    ///   what it wrote would be lost.
    /// - The new page is there, but nobody can write in it while a CPU remembers the previous one:
    ///   its thread would not see what was written.
    /// - The previous one stays until then, because its next owner could be another program.
    pub fn allow_write(&self, address: u64) -> Result<(), Error> {
        accounts::under(self.account, || self.make_writable(address))
    }

    fn make_writable(&self, address: u64) -> Result<(), Error> {
        let start = address / PAGE_SIZE * PAGE_SIZE;
        let mut previous = None;
        loop {
            let regions = self.regions.lock();
            if !self.have_forgotten() {
                drop(regions);
                self.forget_changes();
                continue;
            }
            previous.take().into_iter().for_each(leave_page);
            let region = regions.find(start).ok_or(Error::BAD_ADDRESS)?;
            let Mapped { memory, access, .. } = &region.object;
            if !access.writable {
                return Err(Error::BAD_ADDRESS);
            }
            // As in `for_each_part`.
            cpu::wait_for_checks();
            let place = memory.page_at(region.offset_of(start));
            let mut page = place.load(Ordering::Relaxed);
            let can_write = self.can_write(&region.object, page);
            if !can_write {
                let mut room = Room::new(1).ok_or(Error::OUT_OF_MEMORY)?;
                previous = Some(page);
                page = room.take_copy(page);
                // Whoever sees the address also sees what is there.
                place.store(page, Ordering::Release);
            }
            let access = Access { writable: can_write, ..*access };
            // SAFETY: the lock protects the tables. The CPUs may go on with what there was, and that is
            // right: either the same page, or another one with the same, which has not left yet.
            let result =
                unsafe { memory::change_tables(self.root, |tables| tables.replace(start, page, access)) };
            result.expect("there are only small pages");
            if can_write {
                return Ok(());
            }
            self.changed.fetch_add(1, Ordering::Release);
        }
    }

    /// Returns when no CPU remembers what the tables said before the last change.
    fn forget_changes(&self) {
        let changed = self.changed.load(Ordering::Acquire);
        self.make_cpus_forget();
        self.forgotten.fetch_max(changed, Ordering::Release);
    }

    /// Another space with the same, except for what was said to [`Self::map`]. If others change this
    /// one at the same time, or write in it, the new one can have that or not. It waits for other CPUs,
    /// so nothing can be locked. The current account pays for the new one.
    pub fn copy(&self) -> Result<Self, Error> {
        let new = Self::new()?;
        let result = self.copy_to(&new);
        // Whatever they could write from here on is not for the new one.
        self.forget_changes();
        result.map(|()| new)
    }

    fn copy_to(&self, new: &Self) -> Result<(), Error> {
        let mut next = ADDRESSES.start;
        loop {
            let Some(region) = self.regions.lock().next_from(next) else { return Ok(()) };
            let _room = Self::find_room(&region.addresses)?;
            let Region { addresses, offset, object } = &region;
            next = addresses.end;
            let (memory, offset) = match object.when_cloned {
                WhenCloned::Shared => (object.memory.clone(), *offset),
                WhenCloned::Copied => (Arc::new(self.share(&region)?), 0),
                WhenCloned::Omitted => continue,
                WhenCloned::Zeroed => (Arc::new(Memory::new(addresses.end - addresses.start)?), 0),
            };
            let object = Mapped { memory, ..object.clone() };
            new.insert(Region { addresses: addresses.clone(), offset, object })?;
        }
    }

    /// The pages of a region, for another space. From here on, none of the two can write in them.
    fn share(&self, region: &Region<Mapped>) -> Result<Memory, Error> {
        let Region { addresses, object, .. } = region;
        let mut new = Memory::with_room((addresses.end - addresses.start) / PAGE_SIZE)?;
        for start in addresses.clone().step_by(STEP as usize) {
            let size = STEP.min(addresses.end - start);
            // While it is locked, the pages do not change.
            let _regions = self.regions.lock();
            new.share(object.memory.part(region.offset_of(start), size));
            if object.access.writable {
                // SAFETY: the lock protects the tables, and this only takes something away. If somebody
                // has already put something else there, `allow_write` gives it back.
                let result =
                    unsafe { memory::change_tables(self.root, |tables| tables.protect(start, size)) };
                result.expect("there are only small pages");
                self.changed.fetch_add(1, Ordering::Release);
            }
        }
        Ok(new)
    }

    /// Returns when no CPU remembers what the tables said before.
    fn make_cpus_forget(&self) {
        #[cfg(feature = "qemu")]
        if FORGET_LATE.load(Ordering::Relaxed) {
            let start = cpu::timestamp();
            while cpu::timestamp() - start < crate::time::ticks_in(50) {
                spin_loop();
            }
        }
        // Either a CPU that is arriving at this space sees the change in the tables, or this sees
        // that it has arrived. The other half is in `Presence::arrive`.
        fence(Ordering::SeqCst);
        make_cpus_forget(|cpu| cpu.last_spaces.iter().any(|space| space.load(Ordering::Relaxed) == self.id));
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

    /// Which memory the program sees at `address`, where it can read, and what [`word_in_kernel`] needs
    /// to find it. That is good while somebody has the memory.
    pub fn find_word(&self, address: u64) -> Result<(Word, u64, Arc<Memory>), Error> {
        if !ADDRESSES.contains(&address) {
            return Err(Error::BAD_ADDRESS);
        }
        let regions = self.regions.lock();
        let region = regions.find(address).filter(|region| !region.object.memory.is_of_device());
        let region = region.ok_or(Error::BAD_ADDRESS)?;
        // As in `for_each_part`.
        cpu::wait_for_checks();
        let (offset, memory) = (region.offset_of(address), &region.object.memory);
        let place = (&raw const *memory.page_at(offset)) as u64;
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
            let region = regions.find(address).filter(|region| !region.object.memory.is_of_device());
            let region = region.ok_or(Error::BAD_ADDRESS)?;
            if needed.include(Rights::WRITE) && !region.object.access.writable {
                return Err(Error::BAD_ADDRESS);
            }
            // Otherwise the CPU could go on for a moment with a region that does not have it.
            cpu::wait_for_checks();
            let offset = region.offset_of(address);
            let page = region.object.memory.page_at(offset).load(Ordering::Relaxed);
            if needed.include(Rights::WRITE) && !self.can_write(&region.object, page) {
                drop(regions);
                self.allow_write(address)?;
                continue;
            }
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
            let Mapped { memory, access, .. } = &region.object;
            let phys = memory.page_at(region.offset_of(page.virt)).load(Ordering::Relaxed);
            // Writing can be missing, until somebody needs it.
            let expected = Access { writable: page.access.writable, ..*access };
            assert_eq!((page.phys, page.size, page.access), (phys, PAGE_SIZE, expected));
            let can_write = access.writable && self.can_write(&region.object, phys);
            assert!(can_write || !page.access.writable, "a page of others at {:#x}", page.virt);
            count += 1;
        };
        // SAFETY: the lock protects them.
        unsafe { alisio_paging::for_each_page(self.root, direct_map, &mut visit) };
        let mut missing = 0;
        let mut next = ADDRESSES.start;
        while let Some(Region { addresses, offset, object }) = regions.next_from(next) {
            let pages = object.memory.part(offset, addresses.end - addresses.start);
            missing += pages.iter().filter(|page| page.load(Ordering::Relaxed) == 0).count();
            next = addresses.end;
        }
        assert_eq!((count + missing) as u64 * PAGE_SIZE, regions.total(), "something is missing");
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

/// Where the kernel sees a word that [`Space::find_word`] has found. If somebody changes its page at the
/// same time, it can be the previous one, which stays as it was and does not leave while interrupts are
/// off here: before that, `make_cpus_forget` waits for this CPU.
///
/// # Safety
/// `place` must come from there, for the space that this CPU is using, and somebody must have the memory.
pub unsafe fn word_in_kernel(word: Word, place: u64) -> *mut u64 {
    // SAFETY: promised by the caller, and the list of the memory never moves.
    let page = unsafe { &*(place as *const AtomicU64) };
    direct_map(page.load(Ordering::Acquire)).wrapping_byte_add((word.offset % PAGE_SIZE) as usize)
}

/// Returns when none of the CPUs that `may_remember` some page tables does (Intel SDM vol. 3A, 5.10.5).
/// Nothing can be locked.
pub fn make_cpus_forget(may_remember: impl Fn(&cpus::PerCpu) -> bool) {
    let interrupts_were_on = cpu::disable_interrupts();
    assert!(interrupts_were_on, "another CPU could be waiting for this one");
    let this = cpus::current();
    for cpu in cpus::working().filter(|cpu| may_remember(cpu)) {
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
