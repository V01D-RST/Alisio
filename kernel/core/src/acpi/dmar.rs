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

//! Which IOMMUs there are, and what each one looks after, from the DMAR table (Intel Virtualization
//! Technology for Directed I/O, D51397-019, chapter 8).

use core::ops::Range;

use super::{HEADER_LEN, u16_at, u64_at};
use crate::pci::Place;

/// What the firmware says of the IOMMUs. In this module, a unit is one of them.
#[derive(Clone, Copy, Debug)]
pub struct Remapping<'a> {
    flags: u8,
    structures: &'a [u8],
}

/// One unit (8.3).
#[derive(Clone, Copy, Debug)]
pub struct UnitPlace<'a> {
    /// Physical, of its registers.
    pub address: u64,
    pub size: u64,
    /// Group of buses where all its devices are.
    pub segment: u16,
    /// It also looks after the devices that no other unit does.
    pub has_the_rest: bool,
    scopes: &'a [u8],
}

/// Memory that some devices need all the time, whatever the system does, because the firmware uses them
/// too (8.4).
#[derive(Clone, Debug)]
pub struct Reserved<'a> {
    pub memory: Range<u64>,
    pub segment: u16,
    scopes: &'a [u8],
}

/// How to get to a device (8.3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope<'a> {
    /// It is a bridge, and this is also about all that there is behind it.
    pub has_all_behind: bool,
    /// Where the way starts.
    pub bus: u8,
    /// A device and a function in each bus. The last one is there, and the others are bridges to the next.
    pub path: &'a [[u8; 2]],
}

impl<'a> Remapping<'a> {
    pub(super) fn parse(table: &'a [u8]) -> Self {
        const RESERVED: usize = 12;
        Self {
            flags: table.get(HEADER_LEN + 1).copied().unwrap_or_default(),
            structures: table.get(HEADER_LEN + RESERVED..).unwrap_or_default(),
        }
    }

    /// Whether the units can look at the interrupts of the devices. Without this, what they say of
    /// themselves does not count (8.1).
    pub fn checks_interrupts(&self) -> bool {
        self.flags & 1 << 0 != 0
    }

    /// The firmware asks for the older mode of the local APICs, even if everything has the new one (8.1).
    pub fn avoids_x2apic(&self) -> bool {
        self.flags & 1 << 1 != 0
    }

    pub fn units(&self) -> impl Iterator<Item = UnitPlace<'a>> {
        self.structures_of(0, 16).map(|unit| UnitPlace {
            address: u64_at(unit, 8),
            size: 4096 << (unit[5] & 0xf),
            segment: u16_at(unit, 6),
            has_the_rest: unit[4] & 1 != 0,
            scopes: &unit[16..],
        })
    }

    /// Which of the units sees the interrupts of the controller for devices that the MADT calls `id`, and
    /// how it knows it (8.3.1.1). If there is a way through bridges, the firmware could have changed it, and
    /// there is nothing here.
    pub fn io_apic(&self, id: u8) -> Option<(usize, u16)> {
        self.units().enumerate().find_map(|(index, unit)| {
            const IO_APIC: u8 = 3;
            let (_, _, scope) = all_scopes(unit.scopes).find(|scope| (scope.0, scope.1) == (IO_APIC, id))?;
            let &[[device, function]] = scope.path else { return None };
            Some((index, Place { segment: unit.segment, bus: scope.bus, device, function }.signature()))
        })
    }

    pub fn reserved(&self) -> impl Iterator<Item = Reserved<'a>> {
        self.structures_of(1, 24).map(|region| Reserved {
            // The table has the last address, and not the next one.
            memory: u64_at(region, 8)..u64_at(region, 16).saturating_add(1),
            segment: u16_at(region, 6),
            scopes: &region[24..],
        })
    }

    /// Those of one kind that have at least `len` bytes.
    fn structures_of(&self, kind: u16, len: usize) -> impl Iterator<Item = &'a [u8]> {
        const HEADER: usize = 4;
        let mut rest = self.structures;
        let all = core::iter::from_fn(move || {
            let len = usize::from(u16_at(rest, 2));
            (len >= HEADER).then(|| rest.split_off(..len))?
        });
        all.filter(move |structure| u16_at(structure, 0) == kind && structure.len() >= len)
    }
}

impl<'a> UnitPlace<'a> {
    /// The devices that it looks after, besides those of [`Self::has_the_rest`].
    pub fn scopes(&self) -> impl Iterator<Item = Scope<'a>> {
        scopes(self.scopes)
    }
}

impl<'a> Reserved<'a> {
    /// The devices that need it.
    pub fn scopes(&self) -> impl Iterator<Item = Scope<'a>> {
        scopes(self.scopes)
    }
}

/// Those that are about PCI devices.
fn scopes(bytes: &[u8]) -> impl Iterator<Item = Scope<'_>> {
    const DEVICE: u8 = 1;
    const BRIDGE: u8 = 2;
    all_scopes(bytes).filter_map(|(kind, _, scope)| {
        let is_right = matches!(kind, DEVICE | BRIDGE) && !scope.path.is_empty();
        is_right.then_some(Scope { has_all_behind: kind == BRIDGE, ..scope })
    })
}

/// All of them, with their kind and the name that chips of that kind have in other tables.
fn all_scopes(mut rest: &[u8]) -> impl Iterator<Item = (u8, u8, Scope<'_>)> {
    const HEADER: usize = 6;
    core::iter::from_fn(move || {
        let len = usize::from(*rest.get(1)?);
        let scope = (len >= HEADER).then(|| rest.split_off(..len))??;
        let path = scope[HEADER..].as_chunks().0;
        Some((scope[0], scope[4], Scope { has_all_behind: false, bus: scope[5], path }))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;
    use super::*;
    use crate::random::Random;
    use std::vec;
    use std::vec::Vec;

    /// A structure of that kind, with its length in its place.
    fn structure(kind: u8, fields: &[u8], scopes: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = vec![kind, 0, 0, 0];
        bytes.extend(fields);
        bytes.extend(scopes.concat());
        bytes[2] = bytes.len() as u8;
        bytes
    }

    pub fn scope(kind: u8, bus: u8, path: &[[u8; 2]]) -> Vec<u8> {
        let mut bytes = vec![kind, 6 + 2 * path.len() as u8, 0, 0, 0, bus];
        bytes.extend(path.as_flattened());
        bytes
    }

    pub fn unit(flags: u8, address: u64, scopes: &[Vec<u8>]) -> Vec<u8> {
        let mut fields = vec![flags, 0, 0, 0];
        fields.extend(address.to_le_bytes());
        structure(0, &fields, scopes)
    }

    pub fn reserved(memory: Range<u64>, scopes: &[Vec<u8>]) -> Vec<u8> {
        let mut fields = vec![0; 4];
        fields.extend(memory.start.to_le_bytes());
        fields.extend((memory.end - 1).to_le_bytes());
        structure(1, &fields, scopes)
    }

    pub fn table(flags: u8, structures: &[Vec<u8>]) -> Vec<u8> {
        let mut table = vec![0; HEADER_LEN + 12];
        table[HEADER_LEN] = 38;
        table[HEADER_LEN + 1] = flags;
        table.extend(structures.concat());
        table
    }

    /// Like that of a laptop: a unit for the graphics card, and another for the rest.
    fn laptop() -> Vec<u8> {
        table(
            0b101,
            &[
                unit(0, 0xfed9_0000, &[scope(1, 0, &[[2, 0]])]),
                unit(1, 0xfed9_1000, &[scope(3, 0, &[[30, 7]]), scope(4, 0, &[[30, 6]])]),
                reserved(0x9b00_0000..0x9f80_0000, &[scope(1, 0, &[[2, 0]])]),
                reserved(
                    0x3e2e_0000..0x3e30_0000,
                    &[scope(1, 0, &[[0x14, 0]]), scope(2, 0, &[[1, 0], [3, 2]])],
                ),
                structure(4, &[0; 12], &[]),
            ],
        )
    }

    pub fn parse(table: &[u8]) -> Remapping<'_> {
        Remapping::parse(table)
    }

    #[test]
    fn says_which_units_there_are_and_what_is_theirs() {
        let table = laptop();
        let units: Vec<_> = parse(&table).units().collect();
        let [graphics, rest] = &units[..] else { panic!("{units:?}") };
        assert_eq!((graphics.address, graphics.size, graphics.segment), (0xfed9_0000, 4096, 0));
        assert_eq!((rest.address, rest.has_the_rest, graphics.has_the_rest), (0xfed9_1000, true, false));
        let scopes: Vec<_> = graphics.scopes().collect();
        assert_eq!(scopes, [Scope { has_all_behind: false, bus: 0, path: &[[2, 0]] }]);
        // An interrupt controller and a clock.
        assert_eq!(rest.scopes().count(), 0);
    }

    #[test]
    fn says_who_sees_the_interrupts_of_the_other_devices() {
        let named = |id: u8, scope: Vec<u8>| {
            let mut scope = scope;
            scope[4] = id;
            scope
        };
        let of = |scopes: &[Vec<u8>], id| {
            let table = table(1, &[unit(0, 0x1000, &[scope(1, 0, &[[2, 0]])]), unit(1, 0x2000, scopes)]);
            parse(&table).io_apic(id)
        };
        let controllers = [
            named(2, scope(4, 0, &[[30, 6]])), // a clock
            named(2, scope(3, 0xf0, &[[31, 7]])),
            named(5, scope(3, 1, &[[1, 0]])),
            named(6, scope(3, 0, &[[1, 0], [2, 0]])),
            named(7, scope(3, 0, &[])),
        ];
        assert_eq!(of(&controllers, 2), Some((1, 0xf0ff)));
        assert_eq!(of(&controllers, 5), Some((1, 0x0108)));
        for unknown in [6, 7, 0] {
            assert_eq!(of(&controllers, unknown), None, "{unknown}");
        }
    }

    #[test]
    fn a_unit_can_have_more_registers_and_another_segment() {
        let mut one = unit(0xfe, 0x1000, &[]);
        (one[5], one[6], one[7]) = (0xf3, 0x34, 0x12);
        let table = table(0, &[one]);
        let unit = parse(&table).units().next().unwrap();
        assert_eq!((unit.size, unit.segment, unit.has_the_rest), (0x8000, 0x1234, false));
    }

    #[test]
    fn says_which_memory_devices_always_need() {
        let table = laptop();
        let reserved: Vec<_> = parse(&table).reserved().collect();
        let memory: Vec<_> = reserved.iter().map(|region| region.memory.clone()).collect();
        assert_eq!(memory, [0x9b00_0000..0x9f80_0000, 0x3e2e_0000..0x3e30_0000]);
        let scopes: Vec<_> = reserved[1].scopes().collect();
        let usb = Scope { has_all_behind: false, bus: 0, path: &[[0x14, 0]] };
        let bridge = Scope { has_all_behind: true, bus: 0, path: &[[1, 0], [3, 2]] };
        assert_eq!(scopes, [usb, bridge]);
    }

    #[test]
    fn memory_that_never_ends_is_not_a_mistake_of_this() {
        let mut region = reserved(0x1000..0x2000, &[]);
        region[16..24].fill(0xff);
        let table = table(0, &[region]);
        assert_eq!(parse(&table).reserved().next().unwrap().memory, 0x1000..u64::MAX);
    }

    #[test]
    fn says_what_the_firmware_wants() {
        for (flags, checks, avoids) in
            [(0, false, false), (1, true, false), (2, false, true), (7, true, true)]
        {
            let table = table(flags, &[]);
            let found = parse(&table);
            assert_eq!((found.checks_interrupts(), found.avoids_x2apic()), (checks, avoids));
        }
    }

    #[test]
    fn what_is_not_whole_is_ignored() {
        let whole = laptop();
        let count = |table: &[u8]| (parse(table).units().count(), parse(table).reserved().count());
        assert_eq!(count(&whole), (2, 2));
        let mut before = (0, 0);
        for len in 0..whole.len() {
            let now = count(&whole[..len]);
            assert!(now.0 >= before.0 && now.1 >= before.1 && now.0 <= 2 && now.1 <= 2, "{len}");
            before = now;
        }
        // There is no way to know where the next one is after one without a length.
        assert_eq!(count(&table(0, &[vec![0; 64], unit(0, 0, &[])])), (0, 0));
        let of = |scopes: &[Vec<u8>]| {
            let table = table(0, &[unit(0, 0, scopes)]);
            parse(&table).units().next().unwrap().scopes().map(|scope| scope.bus).collect::<Vec<_>>()
        };
        assert_eq!(of(&[scope(1, 0, &[]), scope(1, 7, &[[1, 1]])]), [7]);
        assert_eq!(of(&[scope(1, 7, &[[1, 1]]), vec![1, 0, 0, 0, 0, 0], scope(1, 8, &[[1, 1]])]), [7]);
    }

    #[test]
    fn garbage_never_panics() {
        let good = laptop();
        let mut random = Random(1);
        for _ in 0..20_000 {
            let mut table = good.clone();
            for _ in 0..1 + random.below(6) {
                table[random.below(good.len() as u64) as usize] = random.next() as u8;
            }
            table.truncate(random.below(good.len() as u64 + 1) as usize);
            let found = parse(&table);
            for unit in found.units() {
                assert!(unit.scopes().count() < 40 && unit.size > 0);
            }
            assert!(found.reserved().map(|region| region.scopes().count()).sum::<usize>() < 40);
        }
    }
}
