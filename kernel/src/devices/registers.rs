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

//! How the kernel reaches what it needs of a device. Any CPU can do it, and each access arrives once and in
//! order, because that memory is not cached.

use core::ptr::with_exposed_provenance_mut;

use alisio_kcore::pci::{Config, Message, Table};

/// The configuration of a function.
#[derive(Clone, Copy)]
pub struct Configuration(usize);

impl Configuration {
    /// # Safety
    /// It must be mapped there, for good, and nothing else may use it.
    pub unsafe fn new(registers: *mut u32) -> Self {
        Self(registers.expose_provenance())
    }

    fn at(&self, offset: u16) -> *mut u32 {
        assert!(offset.is_multiple_of(4) && offset < Self::SIZE);
        with_exposed_provenance_mut(self.0 + usize::from(offset))
    }
}

impl Config for Configuration {
    fn read(&self, offset: u16) -> u32 {
        // SAFETY: it is mapped, as promised to `new`. Reading the configuration has no effects.
        unsafe { self.at(offset).read_volatile() }
    }

    fn write(&self, offset: u16, value: u32) {
        #[cfg(feature = "qemu")]
        let value = crate::selftest::disobeyed(offset, value);
        // SAFETY: as above. The device does not act until `Function::let_act`, and from then on it can use
        // any memory: that is what docs/adr/0014 says of a computer without an IOMMU.
        unsafe { self.at(offset).write_volatile(value) };
    }
}

/// The table where a device looks for what to write to interrupt.
pub struct Entries {
    start: usize,
    count: u16,
}

impl Entries {
    /// # Safety
    /// It must be mapped there, for good, and nothing else may use it.
    pub unsafe fn new(registers: *mut u32, count: u16) -> Self {
        Self { start: registers.expose_provenance(), count }
    }

    pub fn get(&self, number: u16) -> Entry {
        assert!(number < self.count);
        Entry(self.start + usize::from(number) * Table::ENTRY)
    }

    pub fn silence_all(&self) {
        (0..self.count).for_each(|number| self.get(number).silence(true));
    }
}

/// One of them.
pub struct Entry(usize);

impl Entry {
    fn write(&self, word: usize, value: u32) {
        // SAFETY: it is within the table, as promised to `Entries::new`.
        unsafe { with_exposed_provenance_mut::<u32>(self.0 + 4 * word).write_volatile(value) };
    }

    /// The device sends this from here on.
    pub fn start(&self, message: Message) {
        self.silence(true); // it must not be read while it changes
        for (word, value) in [message.address, 0, message.data].into_iter().enumerate() {
            self.write(word, value);
        }
        self.silence(false);
    }

    /// When this returns, the device knows it. Something could still be on its way.
    pub fn silence(&self, is_silent: bool) {
        const CONTROL: usize = 3;
        self.write(CONTROL, if is_silent { Table::SILENT } else { 0 });
        // SAFETY: as above. The answer comes after what was written.
        unsafe { with_exposed_provenance_mut::<u32>(self.0 + 4 * CONTROL).read_volatile() };
    }
}
