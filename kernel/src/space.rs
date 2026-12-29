//! The memory of a program. The lower half of its page tables is its own, and the upper half is
//! the kernel's: all of it, or only what `alisio_arch::gateway` needs, if there is a CPU that
//! would let programs read what it says that they cannot.
//!
//! What is not there is always an entry with a 0. Some CPUs, the same ones, look for its address
//! in their cache before they see that it is not valid ("L1TF" in docs.kernel.org), but nothing
//! is ever kept in the first page of the memory.
//!
//! The kernel never uses the addresses that a program gives it. It looks them up in the tables,
//! and goes to that memory by its own way.

use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::ADDRESSES;
use alisio_arch::cpu;
use alisio_paging::{Access, Caching, MapError, find, for_each_page, for_each_table};

use crate::memory::{self, HALF, PAGES, direct_map};
use crate::once::Once;
use crate::{cpus, crash};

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
    let root = new_page()?;
    if let Some(source) = kernel_side {
        // SAFETY: both are tables, and the new one is only ours. The kernel has finished with
        // the upper half of the other one.
        unsafe { direct_map(root).add(HALF).copy_from_nonoverlapping(direct_map(source).add(HALF), HALF) };
    }
    Ok(root)
}

/// An empty page.
fn new_page() -> Result<u64, MapError> {
    let page = PAGES.lock().as_mut().and_then(|pages| pages.allocate(0)).ok_or(MapError::OutOfMemory)?;
    // SAFETY: it is RAM, in the direct map, and it has just been given to us.
    unsafe { direct_map(page).cast::<u8>().write_bytes(0, PAGE_SIZE as usize) };
    Ok(page)
}

fn free_page(page: u64) {
    let mut pages = PAGES.lock();
    pages.as_mut().expect("it came from there").free(page, 0).expect("it is not free");
}

/// Memory that is not there, or that the program cannot use in that way.
#[derive(Debug, PartialEq, Eq)]
pub struct BadAddress;

pub struct Space {
    root: u64,
    /// Not repeated, unlike the root.
    id: u64,
}

impl Space {
    /// After [`prepare`].
    pub fn new() -> Result<Self, MapError> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let side = KERNEL_SIDE.get().expect("programs cannot run yet");
        Ok(Self { root: new_root(Some(side.root))?, id: LAST.fetch_add(1, Ordering::Relaxed) + 1 })
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Adds memory that only has zeros. If it fails, some of it may already be there.
    pub fn add(&mut self, range: Range<u64>, writable: bool, executable: bool) -> Result<(), MapError> {
        assert!(!(writable && executable), "memory with code cannot change");
        assert!(ADDRESSES.start <= range.start && range.end <= ADDRESSES.end, "not for programs");
        let access = Access { user: true, writable, executable, caching: Caching::Normal };
        for address in range.step_by(PAGE_SIZE as usize) {
            let page = new_page()?;
            // SAFETY: nobody else has these tables, and the page is only for this.
            unsafe {
                memory::change_tables(self.root, |tables| tables.map(address, page, PAGE_SIZE, access))
            }
            .inspect_err(|_| free_page(page))?;
        }
        Ok(())
    }

    /// Copies what the program has at `address`.
    pub fn read(&self, address: u64, into: &mut [u8]) -> Result<(), BadAddress> {
        self.for_each_part(address, into.len(), |memory, part| {
            // SAFETY: it is memory of this program, which cannot free it while it is borrowed.
            // Another CPU could be writing there: nothing depends on what this reads.
            unsafe { into[part.clone()].as_mut_ptr().copy_from_nonoverlapping(memory, part.len()) };
        })
    }

    /// Prepares the contents of a program, before it runs. It can also be memory that the
    /// program cannot write.
    pub fn fill(&mut self, address: u64, with: &[u8]) -> Result<(), BadAddress> {
        self.for_each_part(address, with.len(), |memory, part| {
            // SAFETY: as in `read`, and nobody else has it.
            unsafe { memory.copy_from_nonoverlapping(with[part.clone()].as_ptr(), part.len()) };
        })
    }

    /// Goes through memory of the program, page by page: where the kernel sees it, and which
    /// part of the whole it is.
    fn for_each_part(
        &self,
        address: u64,
        len: usize,
        mut visit: impl FnMut(*mut u8, Range<usize>),
    ) -> Result<(), BadAddress> {
        let end = address.checked_add(len as u64).ok_or(BadAddress)?;
        if address < ADDRESSES.start || end > ADDRESSES.end {
            return Err(BadAddress);
        }
        cpu::wait_for_checks();
        let mut done = 0;
        while done < len {
            let address = address + done as u64;
            // SAFETY: these tables only change with `&mut self`.
            let page = unsafe { find(self.root, direct_map, address) }.ok_or(BadAddress)?;
            assert!(page.access.user, "programs only have their own memory in the lower half");
            let offset = address - page.virt;
            let part = done..len.min(done + (page.size - offset) as usize);
            done = part.end;
            visit(direct_map(page.phys + offset).cast(), part);
        }
        Ok(())
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        assert_ne!(cpu::page_tables(), self.root, "it is still in use");
        // SAFETY: threads leave the space before they drop it, and the tables that the CPUs
        // remember are forgotten with each change. All the pages of the lower half are only of
        // this space, and each one is freed after the last time it is read.
        unsafe {
            direct_map(self.root).add(HALF).write_bytes(0, HALF);
            for_each_page(self.root, direct_map, &mut |page| free_page(page.phys));
            for_each_table(self.root, direct_map, &mut free_page);
        }
    }
}
