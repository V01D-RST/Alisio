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

//! The chips that stand between the devices and the RAM, and only let each device use what it was lent
//! (docs/adr/0014). Those of Intel, which are the ones in the target computers.
//!
//! Section, table and figure numbers in this module are from Intel Virtualization Technology for Directed
//! I/O, D51397-019 (revision 5.20).

mod addresses;
mod interrupts;
mod scopes;
mod tables;
#[cfg(test)]
mod tests;
mod unit;

use alisio_abi::boot::PAGE_SIZE;

pub use addresses::Addresses;
pub use interrupts::{Checks, Interrupts, Mode};
pub use scopes::{Care, look_after};
pub use tables::{Access, Tables};
pub use unit::{Attempt, Capabilities, Domain, Fault, Registers, Sight, Unfit, Unit};

/// The RAM where the tables of a unit are.
pub trait Memory {
    /// Whether a unit sees what the CPUs have not written to the RAM yet. In most laptops it does not (3.10).
    fn is_watched(&self) -> bool;

    /// A page with zeros, or `None` if there are no more.
    fn take_page(&mut self) -> Option<u64>;

    /// One from [`Self::take_page`] that no unit uses any more.
    fn free_page(&mut self, page: u64);

    /// `address` is in one of those pages, as in the next ones.
    fn read(&self, address: u64) -> u64;

    fn write(&mut self, address: u64, value: u64);

    /// Takes these bytes from the caches of the CPUs to the RAM.
    fn flush(&mut self, address: u64, len: u64);

    /// Changes something that a unit can be reading.
    fn show(&mut self, address: u64, value: u64) {
        self.write(address, value);
        self.show_all(address, 8);
    }

    /// After changing all of this.
    fn show_all(&mut self, address: u64, len: u64) {
        if !self.is_watched() {
            self.flush(address, len);
        }
    }

    /// A table without entries, that a unit can read.
    fn take_table(&mut self) -> Option<u64> {
        let table = self.take_page()?;
        self.show_all(table, PAGE_SIZE);
        Some(table)
    }
}
