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

//! What a thread of a program sees (docs/adr/0007): the space of its process and, once it has run a
//! program of another system, also the space of that one, below [`UPPER_PART`].
//!
//! That other program runs with the page tables of its own space, where nothing else is. For this
//! one there are others, which only have a root: each of its entries leads to the tables of one of
//! the two spaces, so what changes there changes here.

use alloc::sync::Arc;

use alisio_abi::program::{ADDRESSES, Error, UPPER_PART};
use alisio_arch::cpu;
use alisio_arch::gateway::{Registers, Stop};
use alisio_kcore::exception::is_write_to_protected;
use alisio_kcore::waits::Word;

use crate::memory::{HALF, direct_map, free_page};
use crate::program::Presence;
use crate::space::{Memory, Space};

pub struct View {
    /// Of the thread that this is for.
    presence: *mut Presence,
    own: Arc<Space>,
    guest: Option<Guest>,
}

struct Guest {
    /// Before the space, because it leads to its tables.
    root: JoinedRoot,
    space: Arc<Space>,
}

/// The only entry of the upper part. All those before it are of the guest.
const UPPER_ENTRY: usize = entry_of(UPPER_PART.start);
const _: () = assert!(UPPER_ENTRY == HALF - 1 && entry_of(UPPER_PART.end - 1) == UPPER_ENTRY);

/// Which entry of the root leads to an address: each one reaches 512 GiB (Intel SDM vol. 3A, 5.5.4).
const fn entry_of(address: u64) -> usize {
    (address >> 39) as usize
}

impl View {
    /// # Safety
    /// `presence` must be that of the thread that has this, which must be in it until it drops this,
    /// and nothing else can be using it with interrupts on.
    pub unsafe fn new(presence: *mut Presence, own: Arc<Space>) -> Self {
        Self { presence, own, guest: None }
    }

    /// Lets the program of this process run: see [`Presence::resume`].
    pub fn resume(&mut self, registers: &mut Registers) -> (Stop, u64) {
        // SAFETY: promised to `new`, and this has the spaces.
        unsafe { Presence::resume(self.presence, registers) }
    }

    /// From here on, `space` is what is below the upper part.
    pub fn look_at(&mut self, space: Arc<Space>) -> Result<(), Error> {
        if self.guest.as_ref().is_some_and(|guest| Arc::ptr_eq(&guest.space, &space)) {
            return Ok(());
        }
        let root = JoinedRoot::new()?;
        (0..UPPER_ENTRY).for_each(|entry| _ = root.complete(entry, &space));
        root.complete(UPPER_ENTRY, &self.own);
        // SAFETY: promised to `new`. All the tables have the kernel's side.
        unsafe { Presence::change(self.presence, root.0, [self.own.id(), space.id()], None) };
        // The CPU does not use the previous ones any more.
        self.guest = Some(Guest { root, space });
        Ok(())
    }

    /// Runs the program that this looks at, with its own segments: `job` lets it run as many times as
    /// it wants, and it gets its space. Meanwhile, `bases` are the segments of this one.
    pub fn run_guest<R>(
        &mut self,
        bases: &mut [u64; 2],
        job: impl FnOnce(&Space, &mut dyn FnMut(&mut Registers) -> (Stop, u64)) -> R,
    ) -> R {
        let guest = self.guest.as_ref().expect("there is one after `look_at`");
        let spaces = [self.own.id(), guest.space.id()];
        // SAFETY: as in `look_at`, and the tables go on until this returns.
        unsafe { Presence::change(self.presence, guest.space.root(), spaces, Some(bases)) };
        // SAFETY: as in `resume`.
        let result =
            job(&guest.space, &mut |registers| unsafe { Presence::resume(self.presence, registers) });
        // SAFETY: as above.
        unsafe { Presence::change(self.presence, guest.root.0, spaces, Some(bases)) };
        result
    }

    /// After a page fault of the program of this process. If there is no error, it can try again: one of
    /// the spaces does let it do that.
    pub fn solve(&mut self, address: u64, error_code: u64) -> Result<(), Error> {
        if is_write_to_protected(error_code) {
            self.space_with(address, 1)?.allow_write(address)
        } else {
            self.complete(address)
        }
    }

    /// Something that one of the spaces may have there, and the tables did not know about it.
    fn complete(&mut self, address: u64) -> Result<(), Error> {
        let guest = self.guest.as_ref().filter(|_| ADDRESSES.contains(&address));
        let guest = guest.ok_or(Error::BAD_ADDRESS)?;
        let entry = entry_of(address);
        let space = if entry == UPPER_ENTRY { &self.own } else { &guest.space };
        guest.root.complete(entry, space).then_some(()).ok_or(Error::BAD_ADDRESS)
    }

    /// Where a part of the memory is. It must be in one of the two spaces.
    fn space_with(&self, address: u64, len: usize) -> Result<&Space, Error> {
        let Some(guest) = &self.guest else { return Ok(&self.own) };
        if address >= UPPER_PART.start {
            return Ok(&self.own);
        }
        let ends_before = address.checked_add(len as u64).is_some_and(|end| end <= UPPER_PART.start);
        if ends_before { Ok(&guest.space) } else { Err(Error::BAD_ADDRESS) }
    }

    /// See the same functions of [`Space`].
    pub fn read(&self, address: u64, into: &mut [u8]) -> Result<(), Error> {
        self.space_with(address, into.len())?.read(address, into)
    }

    pub fn write(&self, address: u64, from: &[u8]) -> Result<(), Error> {
        self.space_with(address, from.len())?.write(address, from)
    }

    pub fn check_writable(&self, address: u64, len: usize) -> Result<(), Error> {
        self.space_with(address, len)?.check_writable(address, len)
    }

    pub fn find_word(&self, address: u64) -> Result<(Word, u64, Arc<Memory>), Error> {
        self.space_with(address, 1)?.find_word(address)
    }
}

/// The root of page tables that are of others.
struct JoinedRoot(u64);

impl JoinedRoot {
    fn new() -> Result<Self, Error> {
        Space::new_root().map(Self)
    }

    /// Takes from `space` what it has in an entry. Whether that was missing. It never has to take
    /// anything else: while a space exists, its tables stay, even if they are empty.
    fn complete(&self, entry: usize, space: &Space) -> bool {
        assert!(entry < HALF, "it is not of programs");
        // SAFETY: it is within the table, which only this thread changes. The CPU does not remember
        // that something was missing (Intel SDM vol. 3A, 5.10.4.3).
        unsafe {
            let own = direct_map(self.0).add(entry);
            let new = space.root_entry(entry);
            let was_missing = own.read_volatile() == 0 && new != 0;
            if was_missing {
                own.write_volatile(new);
            }
            was_missing
        }
    }
}

impl Drop for JoinedRoot {
    fn drop(&mut self) {
        assert_ne!(cpu::page_tables(), self.0, "it is still in use");
        free_page(self.0);
    }
}
