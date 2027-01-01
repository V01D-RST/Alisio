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

//! Which program drives each device (docs/adr/0014).

use super::table::{Entry, Kind, MAX_ENTRIES};
use crate::devices::Which;
use crate::names::Name;

/// A table with as many entries as devices for each program that drives them. `D` is what the program needs.
///
/// Devices can come and go. The place of an entry never changes, so where there was one there can be [nothing]
/// until another one needs it.
///
/// [nothing]: Self::is_nothing
pub struct Drivers<D> {
    entries: [Entry; MAX_ENTRIES],
    /// Those that are always there: the ones of the table of the system.
    fixed: usize,
    count: usize,
    /// For each entry.
    pub devices: [Option<D>; MAX_ENTRIES],
}

const NOTHING: Entry = Entry { kind: Kind::Once, ..Entry::service(Name::new("nothing"), "", &[]) };

impl<D> Drivers<D> {
    /// The table must be right.
    pub fn new(table: &[Entry]) -> Self {
        let mut entries = [NOTHING; MAX_ENTRIES];
        entries[..table.len()].copy_from_slice(table);
        Self { entries, fixed: table.len(), count: table.len(), devices: [const { None }; _] }
    }

    /// Gives a device to a program that knows how to drive it: `is_it` says whether it is one of those. The first
    /// one of each kind has the name that is in the table, so that is the one that others use. Returns its place,
    /// or `None` if there is no such program or no room.
    pub fn add(&mut self, is_it: impl Fn(Which) -> bool, device: D) -> Option<usize> {
        let knows_it = |entry: &Entry| entry.drives.is_some_and(&is_it);
        let first = self.table().iter().position(knows_it)?;
        let index = if self.devices[first].is_none() { first } else { self.repeat(first)? };
        self.devices[index] = Some(device);
        Some(index)
    }

    /// Another entry like that one, if there is room.
    fn repeat(&mut self, first: usize) -> Option<usize> {
        let index = (self.fixed..MAX_ENTRIES).find(|index| self.is_nothing(*index))?;
        let new = self.entries[first];
        let is_free = |name: &Name| self.table().iter().all(|entry| entry.name != *name);
        let name = (2..100).map(|number| new.name.numbered(number)).find(is_free)?;
        self.entries[index] = Entry { name, ..new };
        self.count = self.count.max(index + 1);
        Some(index)
    }

    /// Its device is not there any more, and its program has ended. Another device can have that name.
    pub fn remove(&mut self, index: usize) {
        self.devices[index] = None;
        if index >= self.fixed {
            self.entries[index] = NOTHING;
        }
        while self.count > self.fixed && self.is_nothing(self.count - 1) {
            self.count -= 1;
        }
    }

    /// Whether there was a driver there, and not any more.
    pub fn is_nothing(&self, index: usize) -> bool {
        index >= self.fixed && self.devices[index].is_none()
    }

    /// Who drives the device that is like that.
    pub fn driver_of(&self, is_it: impl Fn(&D) -> bool) -> Option<Name> {
        let index = self.devices.iter().position(|device| device.as_ref().is_some_and(&is_it))?;
        Some(self.entries[index].name)
    }

    pub fn table(&self) -> &[Entry] {
        &self.entries[..self.count]
    }

    /// Whether the one with that index has all that it needs.
    pub fn can_start(&self, index: usize) -> bool {
        self.entries[index].drives.is_none() || self.devices[index].is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{Connection, Identity};

    const DISK: Entry = Entry { name: Name::new("disk"), drives: Some(Which::Class(0x01_0802)), ..NOTHING };
    const ODD: Which = Which::Model { vendor: 0x1234, model: 0x5678 };
    const ODD_DISK: Entry = Entry { name: Name::new("odd-disk"), drives: Some(ODD), ..NOTHING };
    const OTHER: Entry = Entry { name: Name::new("other"), ..NOTHING };

    const fn disk(model: u16) -> Identity {
        Identity { connection: Connection::Pci, vendor: 0x1234, model, class: 0x01_0802 }
    }

    fn names(drivers: &Drivers<char>) -> Vec<(String, Option<char>, bool)> {
        let one = |index: usize| {
            let name = drivers.table()[index].name.as_str().to_owned();
            (name, drivers.devices[index], drivers.can_start(index))
        };
        (0..drivers.table().len()).filter(|index| !drivers.is_nothing(*index)).map(one).collect()
    }

    fn add(drivers: &mut Drivers<char>, identity: Identity, device: char) -> Option<Name> {
        drivers.add(|which| which.includes(identity), device).map(|index| drivers.table()[index].name)
    }

    /// Its place.
    fn add_at(drivers: &mut Drivers<char>, device: char) -> Option<usize> {
        drivers.add(|which| which.includes(disk(1)), device)
    }

    fn expect(drivers: &Drivers<char>, expected: &[(&str, Option<char>, bool)]) {
        let expected: Vec<_> =
            expected.iter().map(|(name, device, can)| (name.to_string(), *device, *can)).collect();
        assert_eq!(names(drivers), expected);
    }

    #[test]
    fn each_device_has_a_program_of_its_own() {
        let mut drivers = Drivers::new(&[DISK, OTHER]);
        expect(&drivers, &[("disk", None, false), ("other", None, true)]);
        assert_eq!(add(&mut drivers, disk(1), 'a'), Some(DISK.name));
        expect(&drivers, &[("disk", Some('a'), true), ("other", None, true)]);
        assert_eq!(add(&mut drivers, disk(1), 'b'), Some(Name::new("disk-2")), "it is another one");
        assert_eq!(add(&mut drivers, disk(7), 'c'), Some(Name::new("disk-3")));
        let all = [("disk", 'a'), ("other", ' '), ("disk-2", 'b'), ("disk-3", 'c')];
        expect(&drivers, &all.map(|(name, device)| (name, Some(device).filter(|d| *d != ' '), true)));
        assert_eq!(drivers.table()[3].drives, DISK.drives);
        let driver_of = |device| drivers.driver_of(|other| *other == device);
        assert_eq!((driver_of('a'), driver_of('c')), (Some(DISK.name), Some(Name::new("disk-3"))));
        assert_eq!(driver_of('d'), None);
    }

    #[test]
    fn nobody_drives_what_is_not_in_the_table() {
        let mut drivers = Drivers::new(&[DISK, OTHER]);
        let network = Identity { class: 0x02_0000, ..disk(0x5678) };
        assert_eq!(add(&mut drivers, network, 'a'), None);
        expect(&drivers, &[("disk", None, false), ("other", None, true)]);
    }

    #[test]
    fn a_device_is_for_the_first_one_that_knows_it() {
        for (table, expected) in [([DISK, ODD_DISK], "disk"), ([ODD_DISK, DISK], "odd-disk")] {
            assert_eq!(add(&mut Drivers::new(&table), disk(0x5678), 'a'), Some(Name::new(expected)));
            assert_eq!(add(&mut Drivers::new(&table), disk(1), 'a'), Some(DISK.name));
        }
        let mut drivers = Drivers::new(&[ODD_DISK, DISK]);
        assert_eq!(add(&mut drivers, disk(0x5678), 'a'), Some(ODD_DISK.name));
        assert_eq!(add(&mut drivers, disk(0x5678), 'b'), Some(Name::new("odd-disk-2")));
        assert_eq!(add(&mut drivers, disk(2), 'c'), Some(DISK.name));
    }

    #[test]
    fn the_name_of_one_that_goes_is_for_the_next_one() {
        let mut drivers = Drivers::new(&[DISK, OTHER]);
        let places = ['a', 'b', 'c'].map(|device| add_at(&mut drivers, device).expect("there is room"));
        assert_eq!(places, [0, 2, 3]);
        drivers.remove(2);
        expect(&drivers, &[("disk", Some('a'), true), ("other", None, true), ("disk-3", Some('c'), true)]);
        assert_eq!(
            drivers.driver_of(|device| *device == 'c'),
            Some(Name::new("disk-3")),
            "it is where it was"
        );
        drivers.remove(0);
        expect(&drivers, &[("disk", None, false), ("other", None, true), ("disk-3", Some('c'), true)]);
        assert_eq!(add_at(&mut drivers, 'd'), Some(0));
        assert_eq!(add_at(&mut drivers, 'e'), Some(2));
        let all = [("disk", 'd'), ("other", ' '), ("disk-2", 'e'), ("disk-3", 'c')];
        expect(&drivers, &all.map(|(name, device)| (name, Some(device).filter(|d| *d != ' '), true)));
        [2, 3, 0].into_iter().for_each(|index| drivers.remove(index));
        assert_eq!(drivers.table().len(), 2);
        // As many times as somebody wants.
        for _ in 0..1000 {
            let places = [0, 2, 3].map(|_| add_at(&mut drivers, 'f').expect("there is room"));
            places.into_iter().for_each(|index| drivers.remove(index));
        }
        expect(&drivers, &[("disk", None, false), ("other", None, true)]);
    }

    #[test]
    fn those_for_which_there_is_no_room_are_left_out() {
        let mut drivers = Drivers::new(&[OTHER, DISK]);
        let added = (0..100).filter(|_| add(&mut drivers, disk(1), 'a').is_some()).count();
        assert_eq!((added, drivers.table().len()), (MAX_ENTRIES - 1, MAX_ENTRIES));
        assert_eq!(drivers.table()[MAX_ENTRIES - 1].name, DISK.name.numbered(MAX_ENTRIES - 1));
    }
}
