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

//! Devices on PCI Express, where the firmware left them.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use alisio_abi::program::Error;
use alisio_kcore::acpi::{ConfigurationSpace, Remapping};
use alisio_kcore::iommu::look_after;
use alisio_kcore::pci::{
    Config, Function, Identity, Left, Messages, Place, StillActive, Table, ZONES, Zone, find_all,
};

use super::interrupts::Signals;
use super::registers::{Configuration, Entries};
use super::sleep;
use crate::console::println;
use crate::iommu::{self, Domain, Guard};
use crate::memory::{self, map_device};
use crate::once::Once;
use crate::space::Memory;

pub struct OnPci {
    pub place: Place,
    identity: Identity,
    function: Function<Configuration>,
    /// Those that lead to it, which have to let it act.
    bridges: Vec<Function<Configuration>>,
    /// Where the registers of the others start.
    others: Vec<u64>,
    /// Where the kernel sees the table of its interrupts, if it has one, since its first driver.
    entries: Once<Entries>,
    /// `None` if nothing checks what it does.
    pub guard: Option<Guard>,
}

/// What is known of one while it has a driver.
pub struct Driven {
    /// What it sees, if it has a guard.
    pub domain: Option<Arc<Domain>>,
    zones: [Option<Zone>; ZONES],
    pub messages: Option<Messages>,
    /// Whether it can use the RAM and interrupt.
    can_act: bool,
}

/// Looks for all of them, and only that: none of them changes. Leaves them in `devices`, and returns how many
/// bridges there are. `spaces` must be what the firmware says, as `table` if the IOMMUs are used.
///
/// # Safety
/// Only once, after `memory::take_over` and `iommu::find`, and before `iommu::start`. Nothing else may use
/// the configuration of the devices.
pub unsafe fn find(
    spaces: impl Iterator<Item = ConfigurationSpace>,
    table: Option<&Remapping>,
    devices: &mut Vec<OnPci>,
) -> usize {
    let mut bridge_count = 0;
    for space in spaces {
        let mut bus = None;
        let config = |place: Place| {
            if bus.is_none_or(|(number, _)| number != place.bus) {
                let address = space.address + Place { device: 0, function: 0, ..place }.offset();
                let registers = map_device(address, 1 << 20);
                let registers = registers.inspect_err(|e| println!("PCI bus {:x} ignored: {e:?}", place.bus));
                bus = Some((place.bus, registers.ok()));
            }
            let (_, registers) = bus?;
            let offset = Place { bus: 0, ..place }.offset() as usize;
            // SAFETY: promised by the caller, and that is mapped for good.
            registers.map(|registers| unsafe { Configuration::new(registers.wrapping_byte_add(offset)) })
        };
        let found = find_all(space.segment, space.buses.clone(), config);
        let zones: Vec<_> = found.iter().map(|found| found.function.zone_addresses()).collect();
        let mut cares = table.map(|table| look_after(table, &found));
        for (index, one) in found.iter().enumerate() {
            if one.function.is_bridge() {
                bridge_count += 1;
                continue;
            }
            let bridges = core::iter::successors(one.behind, |bridge| found[*bridge].behind);
            let others = zones.iter().enumerate().filter(|(other, _)| *other != index);
            let guard = cares.as_mut().and_then(|cares| {
                let is_screen = one.identity.class >> 16 == 3;
                let care = core::mem::take(&mut cares[index]);
                #[cfg(feature = "qemu")]
                let care = crate::selftest::add_needs(care, one.identity);
                let guard = Guard::new(care, one.place, is_screen);
                if guard.is_none() {
                    println!("IOMMU: nothing checks what {} does", one.place);
                }
                guard
            });
            devices.push(OnPci {
                place: one.place,
                identity: one.identity,
                function: one.function,
                bridges: bridges.map(|bridge| found[bridge].function).collect(),
                others: others.flat_map(|(_, zones)| zones.iter().flatten().copied()).collect(),
                entries: Once::new(),
                guard,
            });
        }
    }
    bridge_count
}

/// Its number is only for the log. There is nothing here that tells one computer from another.
impl fmt::Display for OnPci {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {}", self.place, self.identity)
    }
}

impl OnPci {
    /// What its configuration says at `offset`, which must be right.
    pub fn read(&self, offset: u16) -> u32 {
        self.function.0.read(offset)
    }

    pub fn check_driver(&self) -> Result<(), Error> {
        if self.guard.as_ref().is_some_and(|guard| guard.is_hidden) {
            println!("{self} cannot have a driver: the IOMMU cannot tell it from others");
            return Err(Error::NO_PERMISSION);
        }
        Ok(())
    }

    pub fn turn_on(&self) -> Result<Driven, Error> {
        let domain = self.guard.as_ref().map(Guard::new_domain).transpose()?.map(Arc::new);
        let zones = self.function.turn_on(sleep).ok_or(Error::GONE)?;
        if let Some((guard, domain)) = self.guard.as_ref().zip(domain.as_ref()) {
            self.bridges.iter().chain([&self.function]).for_each(Function::keep_apart);
            guard.show(domain);
            // Whatever it did before is not a mistake of this driver.
            iommu::look_at_faults();
        }
        let messages = self.prepare_messages(&zones);
        Ok(Driven { domain, zones, messages, can_act: false })
    }

    /// Leaves the table of its interrupts, if it has one, with all of them silent.
    fn prepare_messages(&self, zones: &[Option<Zone>; ZONES]) -> Option<Messages> {
        let messages = self.function.messages(zones)?;
        let Messages::Table(table) = messages else { return Some(messages) };
        let entries = self.entries.get().or_else(|| {
            let address = zones[table.zone]?.address + table.offset;
            let size = table.range().end - table.offset;
            let registers = map_device(address, size);
            let registers = registers.inspect_err(|e| println!("{self}: no table of interrupts: {e:?}"));
            // SAFETY: the device says that its table is there, and nobody else is going to see it. It is
            // mapped for good.
            Some(self.entries.set(unsafe { Entries::new(registers.ok()?, table.count) }))
        })?;
        entries.silence_all();
        table.set(&self.function, true);
        Some(messages)
    }

    /// The registers of a zone, which has come from [`Driven::zone`], without the table of its interrupts. The
    /// current account pays for the list of the pages.
    pub fn registers(&self, (zone, table): (Zone, Option<(Table, Zone)>)) -> Result<Memory, Error> {
        if zone.size > Memory::MAX_SIZE {
            return Err(Error::OUT_OF_MEMORY);
        }
        let is_checked = self.guard.is_some() && iommu::checks_interrupts();
        let (hidden, own) = match table {
            Some((table, zone)) => (table.hidden(&zone, is_checked), table.pages(&zone)),
            None => (0..0, 0..0),
        };
        // A device could say anything, and its driver would believe it. The kernel has nothing of others
        // where it has that table.
        let pages = || zone.pages(&hidden, &self.others).ok_or(Error::NO_PERMISSION);
        if pages()?.flatten().any(|page| !own.contains(&page) && memory::is_mapped(page)) {
            return Err(Error::NO_PERMISSION);
        }
        Memory::of_registers(pages()?)
    }

    pub fn signals(&self, messages: Messages, number: u16) -> Signals {
        match messages {
            Messages::Table(_) => {
                Signals::Entry(self.entries.get().expect("the driver has started").get(number))
            }
            Messages::Single(single) => Signals::Single(self.function, single),
        }
    }

    /// From here on, it can use the RAM and interrupt.
    pub fn let_act(&self, driven: &mut Driven) {
        if !driven.can_act {
            self.function.let_act(&self.bridges);
            driven.can_act = true;
        }
    }

    /// It does not see anything of its driver any more. Then comes [`Self::stop`].
    pub fn silence(&self, driven: Option<&Driven>) -> Result<Left, StillActive> {
        let result = self.function.silence().map(|()| Left::Quiet);
        if let Some(guard) = &self.guard {
            guard.take_away();
        }
        if let Some(domain) = driven.and_then(|driven| driven.domain.as_ref()) {
            // The loans that are left have nothing to take away.
            domain.end();
        }
        result
    }

    pub fn stop(&self) -> Result<Left, StillActive> {
        self.function.stop(sleep)
    }
}

impl Driven {
    /// One of its zones, and the table of its interrupts with the zone where it is.
    pub fn zone(&self, zone: u64) -> Result<(Zone, Option<(Table, Zone)>), Error> {
        let index = usize::try_from(zone).ok().filter(|zone| *zone < ZONES).ok_or(Error::BAD_ARGUMENT)?;
        let zone = self.zones[index].ok_or(Error::BAD_ARGUMENT)?;
        let table = match self.messages {
            Some(Messages::Table(table)) => self.zones[table.zone].map(|zone| (table, zone)),
            _ => None,
        };
        Ok((zone, table))
    }
}

#[cfg(feature = "qemu")]
impl OnPci {
    /// One that is not there: what it says is in that memory.
    ///
    /// # Safety
    /// It must have a whole configuration, and nothing else may use it while the device exists.
    pub unsafe fn pretend(configuration: *mut u32) -> Self {
        // SAFETY: promised by the caller.
        let function = Function(unsafe { Configuration::new(configuration) });
        Self {
            place: Place { segment: 0, bus: 0, device: 0, function: 0 },
            identity: function.identity().expect("it must have one"),
            function,
            bridges: Vec::new(),
            others: Vec::new(),
            entries: Once::new(),
            guard: None,
        }
    }
}
