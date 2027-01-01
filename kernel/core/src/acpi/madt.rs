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

//! Interrupt controllers of the computer, from the multiple APIC description table, MADT
//! (5.2.12).

use super::{HEADER_LEN, u16_at, u32_at};

/// Section 5.2.12 and its tables, 5.19 to 5.35.
#[derive(Clone, Copy, Debug)]
pub struct InterruptControllers<'a> {
    /// There is also a pair of 8259 controllers, which must be silenced.
    pub has_legacy_pair: bool,
    entries: &'a [u8],
}

/// A logical processor that is ready for use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Processor {
    /// Its name in other tables.
    pub uid: u32,
    /// Its name for the interrupt controllers.
    pub apic_id: u32,
}

/// Input of the local APIC, 0 or 1, that announces serious hardware problems.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NmiInput {
    pub number: u8,
    pub active_low: bool,
}

/// A controller that devices are connected to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoApicPlace {
    /// Its name in other tables.
    pub id: u8,
    /// Physical, of its registers.
    pub address: u64,
    /// Its first input has this number among those of all the controllers.
    pub first_input: u32,
}

/// Where the line of a device arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input {
    pub controller: IoApicPlace,
    /// Among those of that controller. It could be past its last one.
    pub number: u32,
    pub is_active_low: bool,
}

impl<'a> InterruptControllers<'a> {
    pub(super) fn parse(table: &'a [u8]) -> Self {
        const PCAT_COMPAT: u32 = 1 << 0;
        Self {
            has_legacy_pair: u32_at(table, HEADER_LEN + 4) & PCAT_COMPAT != 0,
            entries: table.get(HEADER_LEN + 8..).unwrap_or_default(),
        }
    }

    /// Those ready for use, in the order that the firmware prefers.
    pub fn processors(&self) -> impl Iterator<Item = Processor> {
        const ENABLED: u32 = 1 << 0;
        self.entries().filter_map(|entry| {
            let (flags, processor) = match (entry[0], entry.len()) {
                (0, 8..) => {
                    let processor = Processor { uid: entry[2].into(), apic_id: entry[3].into() };
                    (u32_at(entry, 4), processor)
                }
                (9, 16..) => {
                    let processor = Processor { uid: u32_at(entry, 12), apic_id: u32_at(entry, 4) };
                    (u32_at(entry, 8), processor)
                }
                _ => return None,
            };
            (flags & ENABLED != 0).then_some(processor)
        })
    }

    pub fn io_apics(&self) -> impl Iterator<Item = IoApicPlace> {
        self.entries().filter(|entry| entry[0] == 1 && entry.len() >= 12).map(|entry| IoApicPlace {
            id: entry[2],
            address: u32_at(entry, 4).into(),
            first_input: u32_at(entry, 8),
        })
    }

    /// Where the line that was `line` in the first PCs arrives (5.2.12.4 and 5.2.12.5). `None` if it does
    /// not work as it did, with an interrupt each time that it changes: then it can be of several devices.
    pub fn input_of_line(&self, line: u8) -> Option<Input> {
        const FIRST_PCS: u8 = 0;
        /// Table 5.26. With 0 in either of them, it works as it did.
        const ACTIVE_LOW: u16 = 0b11;
        const BY_LEVEL: u16 = 0b11 << 2;
        let is_it = |entry: &&[u8]| entry[..entry.len().min(4)] == [2, 10, FIRST_PCS, line];
        let changed = self.entries().find(is_it).map(|entry| (u32_at(entry, 4), u16_at(entry, 8)));
        let (number, flags) = changed.unwrap_or((line.into(), 0));
        if flags & BY_LEVEL == BY_LEVEL {
            return None;
        }
        let before = self.io_apics().filter(|controller| controller.first_input <= number);
        let controller = before.max_by_key(|controller| controller.first_input)?;
        let is_active_low = flags & ACTIVE_LOW == ACTIVE_LOW;
        Some(Input { controller, number: number - controller.first_input, is_active_low })
    }

    /// Which input of the local APIC `apic_id` receives NMIs, if any does.
    pub fn nmi_input(&self, apic_id: u32) -> Option<NmiInput> {
        const ACTIVE_LOW: u8 = 0b11;
        let uid = self.processors().find(|p| p.apic_id == apic_id)?.uid;
        self.entries().find_map(|entry| {
            let (all, named, number, flags) = match (entry[0], entry.len()) {
                (4, 6..) => (0xff, entry[2].into(), entry[5], entry[3]),
                (0xa, 12..) => (u32::MAX, u32_at(entry, 4), entry[8], entry[2]),
                _ => return None,
            };
            let ours = (named == uid || named == all) && number < 2;
            ours.then_some(NmiInput { number, active_low: flags & ACTIVE_LOW == ACTIVE_LOW })
        })
    }

    /// Each one starts with its type and its length, which includes both.
    fn entries(&self) -> impl Iterator<Item = &'a [u8]> {
        let mut rest = self.entries;
        core::iter::from_fn(move || {
            let len = usize::from(*rest.get(1)?);
            let (entry, others) = rest.split_at_checked(len).filter(|_| len >= 2)?;
            rest = others;
            Some(entry)
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn table(flags: u32, entries: &[&[u8]]) -> Vec<u8> {
        let mut table = vec![0; HEADER_LEN];
        table.extend(0xfee0_0000u32.to_le_bytes());
        table.extend(flags.to_le_bytes());
        table.extend(entries.concat());
        table
    }

    fn processors(table: &[u8]) -> Vec<(u32, u32)> {
        InterruptControllers::parse(table).processors().map(|p| (p.uid, p.apic_id)).collect()
    }

    fn io_apics(table: &[u8]) -> Vec<u64> {
        InterruptControllers::parse(table).io_apics().map(|place| place.address).collect()
    }

    /// Like QEMU's with two processors.
    const QEMU: &[&[u8]] = &[
        &[0, 8, 0, 0, 1, 0, 0, 0],
        &[0, 8, 1, 1, 1, 0, 0, 0],
        &[1, 12, 0, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0],
        &[2, 10, 0, 0, 2, 0, 0, 0, 0, 0],
        &[2, 10, 0, 9, 9, 0, 0, 0, 13, 0],
        &[4, 6, 0xff, 0, 0, 1],
    ];

    #[test]
    fn finds_processors_controllers_and_the_nmi_input() {
        let table = table(1, QEMU);
        let controllers = InterruptControllers::parse(&table);
        assert!(controllers.has_legacy_pair);
        assert_eq!(processors(&table), [(0, 0), (1, 1)]);
        assert_eq!(io_apics(&table), [0xfec0_0000]);
        assert_eq!(controllers.nmi_input(0), Some(NmiInput { number: 1, active_low: false }));
        assert_eq!(controllers.nmi_input(1), Some(NmiInput { number: 1, active_low: false }));
    }

    #[test]
    fn a_table_without_entries_has_nothing() {
        for table in [table(0, &[]), vec![0; HEADER_LEN]] {
            assert!(!InterruptControllers::parse(&table).has_legacy_pair);
            assert_eq!((processors(&table), io_apics(&table)), (vec![], vec![]));
            assert_eq!(InterruptControllers::parse(&table).nmi_input(0), None);
        }
    }

    /// Laptops list the processors that the largest CPU for the same board would have.
    #[test]
    fn processors_that_are_not_ready_are_left_out() {
        let table = table(
            1,
            &[
                &[0, 8, 1, 0, 1, 0, 0, 0],
                &[0, 8, 2, 2, 0, 0, 0, 0],    // not there
                &[0, 8, 3, 0xff, 2, 0, 0, 0], // could be added while running
                &[0, 8, 4, 4, 1, 0, 0, 0],
            ],
        );
        assert_eq!(processors(&table), [(1, 0), (4, 4)]);
    }

    #[test]
    fn processors_with_long_names_are_found() {
        let processor = |uid: u8, enabled| [9, 16, 0, 0, uid, 1, 0, 0, enabled, 0, 0, 0, uid, 2, 0, 0];
        let table = table(
            0,
            &[
                &processor(1, 1),
                &processor(2, 0),
                &processor(3, 1),
                &[0xa, 12, 0, 0, 3, 2, 0, 0, 1, 0, 0, 0],
                &[0xa, 12, 0, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0],
            ],
        );
        assert_eq!(processors(&table), [(0x201, 0x101), (0x203, 0x103)]);
        let nmi = |apic_id| InterruptControllers::parse(&table).nmi_input(apic_id).unwrap().number;
        assert_eq!((nmi(0x101), nmi(0x103)), (0, 1));
    }

    #[test]
    fn each_processor_may_have_its_own_nmi_input() {
        let table = table(
            0,
            &[
                &[0, 8, 1, 0x10, 1, 0, 0, 0],
                &[0, 8, 2, 0x12, 1, 0, 0, 0],
                &[0, 8, 3, 0x14, 1, 0, 0, 0],
                &[4, 6, 1, 0b0101, 0, 1], // active high, by edges
                &[4, 6, 2, 0b0111, 0, 0], // active low, by edges
                &[4, 6, 3, 0, 0, 2],      // there is no such input
            ],
        );
        let nmi = |apic_id| InterruptControllers::parse(&table).nmi_input(apic_id);
        assert_eq!(nmi(0x10), Some(NmiInput { number: 1, active_low: false }));
        assert_eq!(nmi(0x12), Some(NmiInput { number: 0, active_low: true }));
        assert_eq!(nmi(0x14), None);
        assert_eq!(nmi(1), None); // this is not the name that the controllers use
    }

    #[test]
    fn unknown_entries_are_skipped() {
        let table = table(0, &[&[0x80, 5, 1, 2, 3], &[0x10, 2], QEMU[2], &[3, 8, 0, 0, 0, 0, 0, 0], QEMU[1]]);
        assert_eq!(io_apics(&table), [0xfec0_0000]);
        assert_eq!(processors(&table), [(1, 1)]);
    }

    #[test]
    fn says_where_the_lines_of_the_first_pcs_arrive() {
        let entries: [&[u8]; _] = [
            &[1, 12, 7, 0, 0, 0, 0xc0, 0xfe, 24, 0, 0, 0],
            &[1, 12, 9, 0, 0, 0, 0xc2, 0xfe, 0, 1, 0, 0],
            &[1, 12, 8, 0, 0, 0, 0xc1, 0xfe, 0, 0, 0, 0],
            &[2, 10, 0, 0, 2, 0, 0, 0, 0, 0],
            &[2, 10, 0, 3, 0x13, 1, 0, 0, 0b0111, 0], // active low, by edges
            &[2, 10, 0, 4, 4, 0, 0, 0, 0b0101, 0],    // says it, though it is as always
            &[2, 10, 0, 9, 9, 0, 0, 0, 0b1101, 0],    // by level
            &[2, 10, 1, 6, 9, 0, 0, 0, 0, 0],         // on another bus
            &[2, 10, 0, 3, 99, 0, 0, 0, 0, 0],        // only the first one counts
            &[2, 10, 0, 5, 30, 0, 0, 0, 0, 0],
            &[2, 10, 0, 7, 24, 0, 0, 0, 0, 0], // the first one of a controller
        ];
        let whole = table(1, &entries);
        let controllers = InterruptControllers::parse(&whole);
        let place = IoApicPlace { id: 7, address: 0xfec0_0000, first_input: 24 };
        assert_eq!(controllers.io_apics().next(), Some(place));
        let input = |line| {
            let found = controllers.input_of_line(line)?;
            Some((found.controller.id, found.number, found.is_active_low))
        };
        let expected = [
            (0, Some((8, 2, false))),
            (1, Some((8, 1, false))),
            (3, Some((9, 0x13, true))),
            (4, Some((8, 4, false))),
            (5, Some((7, 6, false))),
            (6, Some((8, 6, false))),
            (7, Some((7, 0, false))),
            (9, None),
        ];
        for (line, found) in expected {
            assert_eq!(input(line), found, "{line}");
        }
        // Nobody has the inputs before the first one.
        let some = table(1, &entries[..2]);
        assert_eq!(InterruptControllers::parse(&some).input_of_line(1), None);
    }

    #[test]
    fn a_wrong_length_ends_the_list() {
        for bad in [&[0x80, 0][..], &[0x80, 1], &[0x80], &[0x80, 200, 0]] {
            let table = table(0, &[QEMU[0], bad]);
            assert_eq!(processors(&table), [(0, 0)], "{bad:?}");
        }
        // Too short for what it says to be.
        assert_eq!(processors(&table(0, &[&[0, 4, 7, 7], QEMU[0]])), [(0, 0)]);
        assert_eq!(io_apics(&table(0, &[&[1, 4, 7, 7], QEMU[2]])), [0xfec0_0000]);
        assert_eq!(processors(&table(0, &[&[9, 8, 0, 0, 1, 0, 0, 0], QEMU[0]])), [(0, 0)]);
    }
}
