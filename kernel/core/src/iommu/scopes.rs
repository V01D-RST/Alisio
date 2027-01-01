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

//! Which unit looks after each device.

use alloc::vec::Vec;
use core::ops::Range;

use alisio_abi::boot::PAGE_SIZE;

use crate::acpi::{Remapping, Scope};
use crate::pci::Found;

/// What the firmware says of a device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Care {
    /// Position in [`Remapping::units`]. `None` if nobody checks what it does.
    pub unit: Option<usize>,
    /// The memory that it always needs.
    pub reserved: Vec<Range<u64>>,
    /// What it does can look as if others did it, so the unit cannot tell them apart.
    pub is_hidden: bool,
}

/// For each of the things that there are in a group of buses.
pub fn look_after<C>(table: &Remapping, found: &[Found<C>]) -> Vec<Care> {
    let Some(first) = found.first() else { return Vec::new() };
    let segment = first.place.segment;
    let mut cares: Vec<_> = (0..found.len())
        .map(|index| Care { is_hidden: is_hidden(found, index), ..Care::default() })
        .collect();
    let units = || table.units().enumerate().filter(|(_, unit)| unit.segment == segment);
    for (position, unit) in units() {
        for index in all_in(unit.scopes(), found) {
            cares[index].unit = Some(position);
        }
    }
    let rest = units().find(|(_, unit)| unit.has_the_rest).map(|(position, _)| position);
    cares.iter_mut().for_each(|care| care.unit = care.unit.or(rest));
    for region in table.reserved().filter(|region| region.segment == segment) {
        let memory = pages_of(&region.memory);
        if memory.is_empty() {
            continue;
        }
        for index in all_in(region.scopes(), found) {
            cares[index].reserved.push(memory.clone());
        }
    }
    cares
}

/// They always are whole pages, but this comes from the firmware (8.4).
fn pages_of(memory: &Range<u64>) -> Range<u64> {
    let start = memory.start / PAGE_SIZE * PAGE_SIZE;
    start..memory.end.checked_next_multiple_of(PAGE_SIZE).unwrap_or(start)
}

/// The bridges that lead to one, from the nearest.
fn bridges_to<C>(found: &[Found<C>], index: usize) -> impl Iterator<Item = usize> {
    core::iter::successors(found[index].behind, |bridge| found[*bridge].behind)
}

fn is_hidden<C>(found: &[Found<C>], index: usize) -> bool {
    bridges_to(found, index).any(|bridge| found[bridge].leads_to.is_some_and(|way| way.hides_who))
}

/// Positions of all that is in any of the scopes, once each.
fn all_in<'a, C>(scopes: impl Iterator<Item = Scope<'a>>, found: &[Found<C>]) -> impl Iterator<Item = usize> {
    let ends: Vec<_> = scopes.filter_map(|scope| Some((end_of(&scope, found)?, scope))).collect();
    (0..found.len()).filter(move |index| {
        let is_in = |(end, scope): &(usize, Scope)| {
            end == index || scope.has_all_behind && bridges_to(found, *index).any(|bridge| bridge == *end)
        };
        ends.iter().any(is_in)
    })
}

/// What is at the end of the way (8.3.1).
fn end_of<C>(scope: &Scope, found: &[Found<C>]) -> Option<usize> {
    let mut bus = Some(scope.bus);
    let mut end = None;
    for [device, function] in scope.path {
        let is_it = |one: &Found<C>| {
            (one.place.device, one.place.function) == (*device, *function) && Some(one.place.bus) == bus
        };
        let index = found.iter().position(is_it)?;
        bus = found[index].leads_to.map(|way| way.bus);
        end = Some(index);
    }
    end
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::acpi::dmar_tests::{parse, reserved, scope, table, unit};
    use crate::pci::tests::Computer;
    use std::vec;

    /// Of a laptop, with a dock: `0:2` graphics, `0:0x14` USB, `0:0x1c` a port with a disk, and `0:0x1d` a
    /// port with a switch, with a device in one of its ports and an old bridge in the other. Behind that one
    /// there is a device, and another way to PCI Express.
    fn laptop() -> Computer {
        let mut computer = Computer::default();
        computer.add(0, 0x02, 0, Computer::DEVICE);
        computer.add(0, 0x14, 0, Computer::DEVICE);
        computer.port(0, 0x1c, 1, 4);
        computer.port(0, 0x1d, 2, 4);
        computer.add(1, 0, 0, Computer::DEVICE);
        computer.port(2, 0, 3, 5);
        computer.port(3, 0, 4, 6);
        computer.port(3, 1, 5, 6);
        computer.add(4, 0, 0, Computer::DEVICE);
        computer.port(5, 0, 6, 7);
        computer.add(6, 1, 0, Computer::DEVICE);
        computer.port(6, 2, 7, 8);
        computer.port(7, 0, 8, 6);
        computer.add(8, 0, 0, Computer::DEVICE);
        computer
    }

    /// For each place, as bus and device.
    fn all(computer: &Computer, table: &[u8]) -> Vec<((u8, u8), Care)> {
        let found = computer.all(0..=0xff);
        let cares = look_after(&parse(table), &found);
        found.iter().map(|found| (found.place.bus, found.place.device)).zip(cares).collect()
    }

    fn units(computer: &Computer, table: &[u8]) -> Vec<((u8, u8), Option<usize>)> {
        all(computer, table).into_iter().map(|(place, care)| (place, care.unit)).collect()
    }

    #[test]
    fn the_last_unit_has_what_the_others_do_not() {
        let table = table(0, &[unit(0, 0x1000, &[scope(1, 0, &[[2, 0]])]), unit(1, 0x2000, &[])]);
        for ((bus, device), unit) in units(&laptop(), &table) {
            assert_eq!(unit, Some(if (bus, device) == (0, 2) { 0 } else { 1 }), "{bus}:{device}");
        }
    }

    #[test]
    fn a_unit_can_have_all_that_is_behind_a_bridge() {
        let bridge = scope(2, 0, &[[0x1d, 0]]);
        let table = table(0, &[unit(0, 0x1000, &[bridge])]);
        let mut found = units(&laptop(), &table);
        found.retain(|(_, unit)| unit.is_some());
        let places: Vec<_> = found.iter().map(|(place, _)| *place).collect();
        let near = [(0, 0x1d), (2, 0), (3, 0), (3, 1), (4, 0), (5, 0)];
        assert_eq!(places, [&near[..], &[(6, 1), (6, 2), (7, 0), (8, 0)]].concat());
    }

    #[test]
    fn the_way_to_a_device_goes_through_bridges() {
        let far = scope(1, 0, &[[0x1d, 0], [0, 0], [1, 0], [0, 0], [1, 0]]);
        let near = scope(1, 1, &[[0, 0]]); // from a bus that is not the first
        let nowhere = [scope(1, 0, &[[2, 0], [0, 0]]), scope(1, 0, &[[0x1e, 0]]), scope(1, 0, &[[2, 1]])];
        let table = table(0, &[unit(0, 1, &nowhere), unit(0, 1, &[far]), unit(0, 1, &[near])]);
        let mut found = units(&laptop(), &table);
        found.retain(|(_, unit)| unit.is_some());
        assert_eq!(found, [((1, 0), Some(2)), ((6, 1), Some(1))]);
        // This is only the bridge, and not what there is behind it.
        let one = scope(1, 0, &[[0x1d, 0]]);
        let table = crate::acpi::dmar_tests::table(0, &[unit(0, 1, &[one])]);
        assert_eq!(units(&laptop(), &table).iter().filter(|(_, unit)| unit.is_some()).count(), 1);
    }

    #[test]
    fn units_of_other_segments_do_not_count() {
        let mut other = unit(1, 0x1000, &[]);
        other[6] = 1;
        let mut memory = reserved(0x1000..0x2000, &[scope(1, 0, &[[2, 0]])]);
        memory[6] = 1;
        let found = all(&laptop(), &table(0, &[other, memory]));
        assert!(found.iter().all(|(_, care)| care.unit.is_none() && care.reserved.is_empty()));
    }

    fn starts_and_ends(care: &Care) -> Vec<(u64, u64)> {
        care.reserved.iter().map(|memory| (memory.start, memory.end)).collect()
    }

    #[test]
    fn says_which_memory_each_one_needs() {
        let regions = [
            reserved(0x1000..0x3000, &[scope(1, 0, &[[0x14, 0]]), scope(1, 0, &[[2, 0]])]),
            reserved(0x8000..0x9000, &[scope(1, 0, &[[0x14, 0]])]),
            reserved(0x5000..0x6000, &[scope(2, 0, &[[0x1c, 0]])]),
        ];
        let mut found = all(&laptop(), &table(0, &regions));
        found.retain(|(_, care)| !care.reserved.is_empty());
        let found: Vec<_> = found.iter().map(|(place, care)| (*place, starts_and_ends(care))).collect();
        let (graphics, usb) = (vec![(0x1000, 0x3000)], vec![(0x1000, 0x3000), (0x8000, 0x9000)]);
        let disk = vec![(0x5000, 0x6000)];
        assert_eq!(found, [((0, 2), graphics), ((0, 0x14), usb), ((0, 0x1c), disk.clone()), ((1, 0), disk)]);
    }

    #[test]
    fn that_memory_is_always_of_whole_pages() {
        let of = |start, end| {
            let table = table(0, &[reserved(Range { start, end }, &[scope(1, 0, &[[2, 0]])])]);
            starts_and_ends(&all(&laptop(), &table)[0].1)
        };
        assert_eq!(of(0x1000, 0x3000), [(0x1000, 0x3000)]);
        assert_eq!(of(0x1fff, 0x2001), [(0x1000, 0x3000)]);
        assert_eq!(of(0x5000, 0x1000), []);
        assert_eq!(of(0x5000, u64::MAX), []);
    }

    #[test]
    fn behind_an_old_bridge_nobody_knows_who_is_who() {
        let mut hidden = all(&laptop(), &table(0, &[]));
        hidden.retain(|(_, care)| care.is_hidden);
        assert_eq!(
            hidden.iter().map(|(place, _)| *place).collect::<Vec<_>>(),
            [(6, 1), (6, 2), (7, 0), (8, 0)]
        );
    }
}
