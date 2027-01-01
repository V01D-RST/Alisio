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

//! With a RAM where a unit only sees what it would see, and a unit that remembers all that it can.

extern crate std;

mod model;

use super::*;
use crate::acpi::dmar_tests;
use crate::pci::Message;
use crate::random::Random;
use model::Model;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::vec::Vec;

/// The RAM of a computer, for the CPUs and for the units.
#[derive(Clone, Default)]
pub struct Ram(Rc<RefCell<Contents>>);

#[derive(Default)]
struct Contents {
    /// What the CPUs see.
    cached: BTreeMap<u64, u64>,
    /// What a unit that does not look at their caches sees.
    written: BTreeMap<u64, u64>,
    is_watched: bool,
    /// The unit does not see any change until it is told something (6.8).
    is_late: bool,
    pages: BTreeSet<u64>,
    last: u64,
    /// All that the CPUs have written: where, and what.
    changes: Vec<(u64, u64)>,
    /// How many more there can be.
    left: usize,
}

impl Ram {
    pub fn new(is_watched: bool, pages: usize) -> Self {
        let ram = Self::default();
        let mut contents = ram.0.borrow_mut();
        (contents.is_watched, contents.left, contents.last) = (is_watched, pages, 0x7_0000_0000);
        drop(contents);
        ram
    }

    pub fn is_a_page(&self, address: u64) -> bool {
        self.0.borrow().pages.contains(&address)
    }

    pub fn pages_in_use(&self) -> usize {
        self.0.borrow().pages.len()
    }

    pub fn set_left(&self, pages: usize) {
        self.0.borrow_mut().left = pages;
    }

    /// As a unit does, in one of the pages that it was given.
    pub fn seen(&self, address: u64) -> u64 {
        let contents = self.0.borrow();
        assert!(
            contents.pages.contains(&(address & !0xfff)),
            "a unit reads {address:#x}, which is not its own"
        );
        let sees_all = contents.is_watched && !contents.is_late;
        let place = if sees_all { &contents.cached } else { &contents.written };
        // Whatever there was before.
        place.get(&address).copied().unwrap_or(0xdead_beef_dead_beef)
    }

    /// A unit has been told something.
    fn see_all(&self) {
        let contents = &mut *self.0.borrow_mut();
        if contents.is_late {
            contents.written = contents.cached.clone();
        }
    }

    /// Whether the entry of 128 bits that is there was never changed by halves: a unit could have read it.
    fn was_never_by_halves(&self, entry: u64) -> bool {
        let mut is_there = false;
        self.0.borrow().changes.iter().all(|(place, value)| {
            if *place == entry {
                is_there = value & 1 != 0;
            }
            *place != entry + 8 || !is_there
        })
    }

    /// Both see what a unit writes.
    pub fn write_as_unit(&self, address: u64, value: u64) {
        let mut contents = self.0.borrow_mut();
        assert!(contents.pages.contains(&(address & !0xfff)));
        contents.cached.insert(address, value);
        contents.written.insert(address, value);
    }
}

impl Memory for Ram {
    fn is_watched(&self) -> bool {
        self.0.borrow().is_watched
    }

    fn take_page(&mut self) -> Option<u64> {
        let mut contents = self.0.borrow_mut();
        contents.left = contents.left.checked_sub(1)?;
        contents.last += 0x1000;
        let page = contents.last;
        contents.pages.insert(page);
        contents.cached.extend((page..page + 0x1000).step_by(8).map(|address| (address, 0)));
        Some(page)
    }

    fn free_page(&mut self, page: u64) {
        let mut contents = self.0.borrow_mut();
        assert!(contents.pages.remove(&page), "{page:#x} is not in use");
        contents.left += 1;
    }

    fn read(&self, address: u64) -> u64 {
        let contents = self.0.borrow();
        assert!(address.is_multiple_of(8) && contents.pages.contains(&(address & !0xfff)));
        contents.cached[&address]
    }

    fn write(&mut self, address: u64, value: u64) {
        let mut contents = self.0.borrow_mut();
        assert!(address.is_multiple_of(8) && contents.pages.contains(&(address & !0xfff)));
        contents.cached.insert(address, value);
        contents.changes.push((address, value));
    }

    fn flush(&mut self, address: u64, len: u64) {
        let contents = &mut *self.0.borrow_mut();
        let lines = (address / 64 * 64..address + len).step_by(8);
        contents.written.extend(lines.map(|address| (address, contents.cached[&address])));
    }
}

/// Where a unit with these tables takes an address, and what can be done there (3.7).
pub fn translate(ram: &Ram, root: u64, levels: u32, address: u64) -> Option<(u64, Access)> {
    let (mut table, mut read, mut write) = (root, true, true);
    if address >> (12 + 9 * levels) != 0 {
        return None;
    }
    for level in (0..levels).rev() {
        let entry = ram.seen(table + (address >> (12 + 9 * level) & 0x1ff) * 8);
        // Table 47: the rest must be 0 in the units of these tests.
        assert_eq!(entry & !(0x7f_ffff_f000 | 0b11), 0, "reserved bits in {entry:#x}");
        (read, write) = (read && entry & 1 != 0, write && entry & 2 != 0);
        if !read && !write {
            return None;
        }
        table = entry & !0xfff;
    }
    Some((table | address & 0xfff, Access { read, write }))
}

const READ: Access = Access { read: true, write: false };
const WRITE: Access = Access { read: false, write: true };
const BOTH: Access = Access { read: true, write: true };

#[test]
fn a_device_sees_what_it_was_lent_and_nothing_else() {
    for levels in 3..=5 {
        let mut ram = Ram::new(false, 100);
        let mut tables = Tables::new(levels, &mut ram).unwrap();
        // Across the end of a table.
        tables.map(0x1f_e000, [0x5000, 0x9000, 0x3000].into_iter(), READ, &mut ram).unwrap();
        tables.map(0x7f_c000_0000, [0x6000].into_iter(), WRITE, &mut ram).unwrap();
        let at = |address| translate(&ram, tables.root, levels, address);
        assert_eq!(at(0x1f_e123), Some((0x5123, READ)));
        assert_eq!(at(0x1f_f000), Some((0x9000, READ)));
        assert_eq!(at(0x20_0fff), Some((0x3fff, READ)));
        assert_eq!(at(0x7f_c000_0008), Some((0x6008, WRITE)));
        for nothing in [0, 0x1f_d000, 0x20_1000, 0x7f_c000_1000, 0x3f_e000] {
            assert_eq!(at(nothing), None, "{nothing:#x}");
        }
        let root = tables.root;
        tables.unmap(0x1f_f000, 1, &mut ram);
        let at = |address| translate(&ram, root, levels, address);
        assert_eq!(
            (at(0x1f_f000), at(0x1f_e000), at(0x20_0000)),
            (None, Some((0x5000, READ)), Some((0x3000, READ)))
        );
        tables.free(&mut ram);
        assert_eq!(ram.pages_in_use(), 0);
    }
}

#[test]
fn without_memory_nothing_is_lost() {
    for left in 0..8 {
        let mut ram = Ram::new(true, left);
        let Some(mut tables) = Tables::new(4, &mut ram) else {
            assert_eq!(left, 0);
            continue;
        };
        let result = tables.map(0x1f_f000, [0x5000, 0x6000].into_iter(), BOTH, &mut ram);
        assert_eq!(result.is_ok(), left >= 5, "{left}");
        // Also what was never there.
        tables.unmap(0x1f_f000, 2, &mut ram);
        assert_eq!(translate(&ram, tables.root, 4, 0x1f_f000), None);
        tables.free(&mut ram);
        assert_eq!(ram.pages_in_use(), 0);
    }
}

#[test]
fn says_how_much_memory_a_loan_can_need() {
    // As if it was in the middle of everything: a page, a table of pages, and more than a table of tables.
    for (start, count) in [(0x7f_ffff_f000, 2), (0x7f_ffe0_1000, 512), (0x7f_7fff_f000, 0x4_0201)] {
        let mut ram = Ram::new(true, 10_000);
        let mut tables = Tables::new(5, &mut ram).unwrap();
        tables.map(start, core::iter::repeat_n(0x5000, count), BOTH, &mut ram).unwrap();
        let (needed, most) = (ram.pages_in_use() as u64 - 1, Tables::most_pages(count as u64 * 0x1000));
        assert!(needed <= most && most < needed + 6, "{needed} {most}");
    }
}

#[test]
fn any_change_leaves_what_it_should() {
    let mut random = Random(1);
    for round in 0..40 {
        let levels = 3 + round % 3;
        let mut ram = Ram::new(round % 2 == 0, 1000);
        let mut tables = Tables::new(levels, &mut ram).unwrap();
        let mut model = BTreeMap::new();
        for _ in 0..200 {
            let start = random.below(3) * (1 << 30) + random.below(1200);
            let (start, count) = (start * 0x1000 % (1 << 39), 1 + random.below(30));
            let places = || (0..count).map(|page| start + page * 0x1000);
            if places().any(|place| model.contains_key(&place)) {
                tables.unmap(start, count, &mut ram);
                places().for_each(|place| _ = model.remove(&place));
            } else {
                let access = [READ, WRITE, BOTH][random.below(3) as usize];
                let pages: Vec<_> = places().map(|_| random.below(1 << 20) * 0x1000).collect();
                let before = ram.pages_in_use() as u64;
                tables.map(start, pages.iter().copied(), access, &mut ram).unwrap();
                assert!(ram.pages_in_use() as u64 - before <= Tables::most_pages(count * 0x1000));
                model.extend(places().zip(pages.into_iter().map(|page| (page, access))));
            }
            for place in (0..60).map(|page| (start + page * 0x1000).saturating_sub(0x1_0000)) {
                assert_eq!(translate(&ram, tables.root, levels, place), model.get(&place).copied());
            }
        }
        tables.free(&mut ram);
        assert_eq!(ram.pages_in_use(), 0);
    }
}

/// Of the devices of these tests.
const NETWORK: u16 = 0x0010;
const DISK: u16 = 0x0100;
const OTHER: u16 = 0x0101;

/// A unit that has started, without anything for any device.
fn started(model: &Model) -> Unit<Model, Ram> {
    let mut unit = Unit::new(model.clone(), model.ram.clone()).unwrap();
    unit.add(NETWORK).unwrap();
    unit.hide(NETWORK);
    unit.start(None);
    unit
}

/// All that a unit has to tell.
fn faults(unit: &Unit<Model, Ram>) -> Vec<Fault> {
    core::iter::from_fn(|| unit.take_fault()).collect()
}

/// Shows those pages to a device, from that address.
fn lend(
    unit: &mut Unit<Model, Ram>,
    ram: &mut Ram,
    source: u16,
    start: u64,
    pages: &[u64],
) -> (Domain, Tables) {
    let domain = unit.take_domain().unwrap();
    let mut tables = Tables::new(unit.capabilities.levels_and_bits(39).0, ram).unwrap();
    tables.map(start, pages.iter().copied(), BOTH, ram).unwrap();
    unit.add(source).unwrap();
    unit.show(source, Sight::Tables { root: tables.root, levels: tables.levels, domain });
    (domain, tables)
}

#[test]
fn says_what_a_unit_can_do() {
    for found in [model::GRAPHICS, model::REST] {
        assert_eq!([30, 39, 48].map(|bits| found.levels_and_bits(bits)), [(4, 39); 3]);
        assert!(!found.is_watching() && found.checks_interrupts() && found.has_wide_ids());
        assert_eq!((found.domains(), found.registers_size()), (256, 4096));
        assert!(found.lets_read_nothing());
    }
    let found = model::EMULATED;
    assert_eq!([33, 39, 40].map(|bits| found.levels_and_bits(bits)), [(3, 39); 3], "it has no more");
    assert_eq!((found.domains(), found.lets_read_nothing()), (65536, false));
    // Of 52 bits, with all the levels.
    let several = Capabilities { basic: model::REST.basic | 0xa << 8 | 0x3f << 16, ..model::REST };
    let shapes = [30, 39, 40, 49, 58].map(|bits| several.levels_and_bits(bits));
    assert_eq!(shapes, [(3, 39), (3, 39), (4, 48), (5, 57), (5, 57)]);
    // They can have the registers of the faults after the first page.
    let far = Capabilities { basic: 0x3f0 << 24 | 0x1f << 40, extended: 0 };
    assert_eq!(far.registers_size(), 0x3f00 + 0x200);
}

#[test]
fn a_device_only_reaches_what_it_was_lent() {
    for model in Model::all() {
        let mut ram = model.ram.clone();
        let mut unit = started(&model);
        lend(&mut unit, &mut ram, NETWORK, 0x10_0000, &[0x5000, 0x8000]);
        lend(&mut unit, &mut ram, DISK, 0x10_0000, &[0x6000]);
        assert_eq!(model.write(NETWORK, 0x10_0010), Some(0x5010));
        assert_eq!(model.write(NETWORK, 0x10_1010), Some(0x8010));
        assert_eq!(model.write(DISK, 0x10_0010), Some(0x6010));
        for (source, address) in
            [(DISK, 0x10_1000), (NETWORK, 0x5000), (OTHER, 0x10_0000), (0xff00, 0x10_0000)]
        {
            assert_eq!(model.write(source, address), None, "{source:x} {address:x}");
        }
    }
}

#[test]
fn nothing_of_what_ended_is_remembered() {
    for model in Model::all() {
        let mut ram = model.ram.clone();
        let mut unit = started(&model);
        // Before it is lent, the unit has already looked.
        assert_eq!(model.write(NETWORK, 0x10_0000), None);
        let (domain, mut tables) = lend(&mut unit, &mut ram, NETWORK, 0x10_0000, &[0x5000]);
        assert_eq!(model.write(NETWORK, 0x10_0000), Some(0x5000));
        assert_eq!(model.write(NETWORK, 0x10_1000), None);
        tables.map(0x10_1000, [0x7000].into_iter(), BOTH, &mut ram).unwrap();
        unit.has_mapped(domain);
        assert_eq!(model.write(NETWORK, 0x10_1000), Some(0x7000));
        tables.unmap(0x10_0000, 1, &mut ram);
        unit.forget(domain);
        assert_eq!(model.write(NETWORK, 0x10_0000), None, "a loan has ended");
        assert_eq!(model.write(NETWORK, 0x10_1000), Some(0x7000));
        unit.hide(NETWORK);
        assert_eq!(model.write(NETWORK, 0x10_1000), None, "it has no driver");
        tables.free(&mut ram);
        unit.leave_domain(domain);
        // Another one with the same number.
        let (again, _) = lend(&mut unit, &mut ram, DISK, 0x10_1000, &[0x9000]);
        assert_eq!(again.0, domain.0);
        assert_eq!(model.write(DISK, 0x10_1000), Some(0x9000));
        assert_eq!(model.write(DISK, 0x10_0000), None);
    }
}

#[test]
fn a_device_can_see_everything_if_it_must() {
    for model in Model::all() {
        let mut unit = Unit::new(model.clone(), model.ram.clone()).unwrap();
        unit.add(NETWORK).unwrap();
        unit.show(NETWORK, Sight::All);
        // It never stops seeing it.
        assert_eq!(model.write(NETWORK, 0x12_3456), Some(0x12_3456));
        model.must_always_reach(NETWORK, 0x12_3456);
        unit.start(None);
        assert_eq!(model.write(DISK, 0x12_3456), Some(0x12_3456), "it does not need to do anything");
        unit.add(DISK).unwrap();
        unit.hide(DISK);
        assert_eq!(model.write(NETWORK, 0x7f_0000_1000), Some(0x7f_0000_1000));
        assert_eq!(model.write(DISK, 0x12_3456), None);
    }
}

#[test]
fn whatever_the_firmware_left_does_not_matter() {
    for model in Model::all() {
        model.leave_as_firmware();
        let mut ram = model.ram.clone();
        let mut unit = started(&model);
        assert_eq!(model.write(OTHER, 0x10_0000), None);
        lend(&mut unit, &mut ram, NETWORK, 0x10_0000, &[0x5000]);
        assert_eq!(model.write(NETWORK, 0x10_0000), Some(0x5000));
        // The unit protected this for the firmware.
        tables_with(&mut unit, &mut ram, DISK, 0x10_0000, model::PROTECTED);
        assert_eq!(model.write(DISK, 0x10_0000), Some(model::PROTECTED));
        assert_eq!(faults(&unit).len(), 1, "those of before do not count");
        assert_eq!(model.interrupts(), [], "nobody has said where");
    }
}

#[test]
fn nor_does_what_it_left_for_the_interrupts() {
    for model in Model::all().into_iter().filter(|model| model.checks_interrupts()) {
        model.leave_as_firmware();
        let mut ram = model.ram.clone();
        let mut unit = Unit::new(model.clone(), ram.clone()).unwrap();
        let mut table = Interrupts::new(false, &mut ram).unwrap();
        unit.start(Some(&table));
        assert_eq!(model.interrupt(NETWORK, Message::to(3, 0x51)), None, "without asking the unit");
        let message = table.set(0x51, NETWORK, 3, &mut ram);
        unit.forget_interrupts();
        assert_eq!(model.interrupt(NETWORK, message), Some((3, 0x51)));
    }
}

#[test]
fn a_unit_never_sees_something_by_halves() {
    let model = Model::all().remove(0);
    let mut ram = model.ram.clone();
    let mut unit = started(&model);
    for page in 1..4 {
        let (_, tables) = lend(&mut unit, &mut ram, NETWORK, 0x10_0000, &[page * 0x1000]);
        let is_it = |change: &&(u64, u64)| change.1 == tables.root | 1;
        let entry = ram.0.borrow().changes.iter().find(is_it).expect("the device sees them").0;
        assert!(ram.was_never_by_halves(entry));
    }
    let mut table = Interrupts::new(true, &mut ram).unwrap();
    for cpu in 1..4 {
        table.set(0x51, NETWORK, cpu, &mut ram);
        assert!(ram.was_never_by_halves(table.address + 0x51 * 16));
    }
}

#[test]
fn it_can_be_told_as_many_things_as_necessary() {
    for model in Model::all() {
        let mut ram = model.ram.clone();
        let mut unit = started(&model);
        let (domain, _) = lend(&mut unit, &mut ram, NETWORK, 0x10_0000, &[0x5000]);
        // More than those that fit in the queue.
        (0..300).for_each(|_| unit.forget(domain));
        assert_eq!(model.write(NETWORK, 0x10_0000), Some(0x5000));
    }
}

fn tables_with(unit: &mut Unit<Model, Ram>, ram: &mut Ram, source: u16, start: u64, page: u64) {
    lend(unit, ram, source, start, &[page]);
}

#[test]
fn what_is_blocked_is_told() {
    for model in Model::all() {
        let mut ram = model.ram.clone();
        let mut unit = started(&model);
        let domain = unit.take_domain().unwrap();
        let mut tables = Tables::new(unit.capabilities.levels_and_bits(39).0, &mut ram).unwrap();
        tables.map(0x10_0000, [0x5000].into_iter(), READ, &mut ram).unwrap();
        unit.add(NETWORK).unwrap();
        unit.show(NETWORK, Sight::Tables { root: tables.root, levels: tables.levels, domain });
        unit.tell_faults(Message { address: 0xfee0_1000, data: 0xf3 }, 0x1200);
        assert_eq!(model.interrupts(), []);

        assert_eq!(model.read(NETWORK, 0x10_0123), Some(0x5123));
        assert_eq!(model.write(NETWORK, 0x10_0123), None);
        assert_eq!(model.interrupts(), [(0x1200_fee0_1000, 0xf3)]);
        assert_eq!(model.read(NETWORK, 0x20_0123), None);
        assert_eq!(model.interrupts().len(), 1, "it was already told");
        let first = Fault { source: NETWORK, reason: 5, attempt: Attempt::Write(0x10_0000) };
        let second = Fault { source: NETWORK, reason: 6, attempt: Attempt::Read(0x20_0000) };
        assert_eq!(unit.take_fault(), Some(first));
        // This comes while somebody is looking.
        assert_eq!(model.read(DISK, 0x3000), None);
        let last = Fault { source: DISK, reason: 1, attempt: Attempt::Read(0x3000) };
        // Those that only have room for one lose the second, and what comes until somebody knows that.
        let expected: &[_] = if model.fault_count() == 1 { &[] } else { &[second, last] };
        assert_eq!(faults(&unit), expected);
        assert_eq!(model.interrupts().len(), 1);
        assert_eq!(model.read(DISK, 0x3000), None);
        assert_eq!(model.interrupts().len(), 2, "whatever comes after the last one is told");
        assert_eq!(faults(&unit), [last]);
        assert_eq!(unit.take_fault(), None);
    }
}

#[test]
fn the_oldest_faults_are_first() {
    for model in Model::all() {
        let unit = started(&model);
        let count = model.fault_count() as u64;
        let mut all = 1..;
        // Each time they start at another place.
        for _ in 0..5 {
            let some: Vec<_> = all.by_ref().take((count / 2 + 1).min(count) as usize).collect();
            some.iter().for_each(|page| assert_eq!(model.write(NETWORK, page * 0x1000), None));
            let expected: Vec<_> = some.iter().map(|page| Attempt::Write(page * 0x1000)).collect();
            assert_eq!(faults(&unit).iter().map(|fault| fault.attempt).collect::<Vec<_>>(), expected);
        }
    }
}

#[test]
fn a_unit_that_lies_does_not_keep_the_cpu() {
    let model = Model::all().remove(0);
    let unit = started(&model);
    model.start_lying();
    assert_eq!(unit.take_fault(), None);
}

#[test]
fn a_unit_can_check_only_the_interrupts() {
    for model in Model::all().into_iter().filter(|model| model.checks_interrupts()) {
        let mut ram = model.ram.clone();
        let mut unit = Unit::new(model.clone(), ram.clone()).unwrap();
        let table = Interrupts::new(false, &mut ram).unwrap();
        unit.start(Some(&table));
        assert_eq!(model.write(NETWORK, 0x5000), Some(0x5000));
        assert_eq!(model.interrupt(NETWORK, Message::to(3, 0x51)), None);
        // Until one of its devices must not see everything.
        unit.add(DISK).unwrap();
        unit.show(DISK, Sight::All);
        assert_eq!(model.write(NETWORK, 0x5000), Some(0x5000));
        lend(&mut unit, &mut ram, NETWORK, 0x10_0000, &[0x5000]);
        assert_eq!(model.write(DISK, 0x5000), Some(0x5000));
        assert_eq!((model.write(NETWORK, 0x5000), model.write(NETWORK, 0x10_0000)), (None, Some(0x5000)));
    }
}

#[test]
fn a_device_that_never_stops_failing_can_be_ignored() {
    for model in Model::all() {
        let mut ram = model.ram.clone();
        let mut unit = started(&model);
        lend(&mut unit, &mut ram, NETWORK, 0x10_0000, &[0x5000]);
        assert_eq!(model.write(NETWORK, 0), None);
        assert_eq!(faults(&unit).len(), 1);
        unit.ignore(NETWORK);
        assert_eq!(model.write(NETWORK, 0), None);
        assert_eq!(model.write(NETWORK, 0x10_0000), Some(0x5000), "for the rest, all is the same");
        assert_eq!(faults(&unit), []);
        unit.hide(NETWORK);
        assert_eq!(model.write(NETWORK, 0), None);
        assert_eq!(faults(&unit).len(), 1, "whatever comes later is news");
        // Without anything else in its bus.
        unit.ignore(0x3300);
    }
}

#[test]
fn there_are_not_more_domains_than_the_unit_has() {
    let model = Model::all().remove(0);
    let mut unit = started(&model);
    let count = unit.capabilities.domains().min(256) as usize;
    let mut taken: Vec<_> = core::iter::from_fn(|| unit.take_domain()).map(|domain| domain.0).collect();
    // The unit uses 0 for itself, and another one is for those that see everything.
    assert_eq!(taken.len(), count - 2);
    taken.sort_unstable();
    taken.dedup();
    assert_eq!((taken.len(), taken[0]), (count - 2, 2));
    unit.leave_domain(Domain(7));
    assert_eq!(unit.take_domain().map(|domain| domain.0), Some(7));
}

#[test]
fn only_its_own_interrupts_arrive() {
    for model in Model::all().into_iter().filter(|model| model.checks_interrupts()) {
        let mut ram = model.ram.clone();
        let mut unit = Unit::new(model.clone(), ram.clone()).unwrap();
        for is_wide in [false, true] {
            if is_wide && !unit.capabilities.has_wide_ids() {
                continue;
            }
            let mut table = Interrupts::new(is_wide, &mut ram).unwrap();
            unit.start(Some(&table));
            let message = table.set(0x51, NETWORK, 3, &mut ram);
            unit.forget_interrupts();
            assert_eq!(model.interrupt(NETWORK, message), Some((3, 0x51)));
            assert_eq!(model.interrupt(DISK, message), None, "it is of another");
            assert_eq!(model.interrupt(NETWORK, Message::to(3, 0x51)), None, "without asking the unit");
            let far = if is_wide { 0x1_2345 } else { 0xfe };
            let other = table.set(0xef, DISK, far, &mut ram);
            unit.forget_interrupts();
            assert_eq!(model.interrupt(DISK, other), Some((far, 0xef)));
            assert_eq!(model.interrupt(NETWORK, message), Some((3, 0x51)));
            table.clear(0x51, &mut ram);
            unit.forget_interrupts();
            assert_eq!(model.interrupt(NETWORK, message), None);
            let first = Fault { source: DISK, reason: 0x26, attempt: Attempt::Interrupt(0x51) };
            assert_eq!(faults(&unit)[0], first);
        }
    }
}

#[test]
fn a_unit_that_cannot_do_enough_is_not_used() {
    let without = |change: &dyn Fn(&mut Capabilities)| {
        let model = Model::all().remove(0);
        change(&mut model.capabilities.borrow_mut());
        Unit::new(model.clone(), model.ram.clone()).err()
    };
    assert_eq!(without(&|_| ()), None);
    assert_eq!(without(&|can| can.extended &= !(1 << 1)), Some(Unfit::NoQueue));
    assert_eq!(without(&|can| can.extended &= !(1 << 6)), Some(Unfit::NoWayThrough));
    assert_eq!(without(&|can| can.basic &= !(0x1f << 8)), Some(Unfit::NoTables));
    assert_eq!(without(&|can| (can.basic, can.extended) = (0, 0)), Some(Unfit::Silent));
    assert_eq!(without(&|can| (can.basic, can.extended) = (u64::MAX, u64::MAX)), Some(Unfit::Silent));
    let model = Model::all().remove(0);
    model.ram.set_left(2);
    assert_eq!(Unit::new(model.clone(), model.ram.clone()).err(), Some(Unfit::OutOfMemory));
    assert_eq!(model.ram.pages_in_use(), 0);
}

#[test]
#[should_panic(expected = "the IOMMU does not answer")]
fn a_unit_that_stops_answering_stops_the_system() {
    let model = Model::all().remove(0);
    let mut unit = started(&model);
    model.stop_answering();
    unit.forget(Domain(5));
}

#[test]
#[should_panic(expected = "the IOMMU does not understand")]
fn a_unit_that_does_not_understand_stops_the_system() {
    let model = Model::all().remove(0);
    let mut unit = started(&model);
    model.stop_understanding();
    unit.forget(Domain(5));
}

#[test]
#[should_panic(expected = "0100 still sees that")]
fn nothing_that_a_device_sees_is_given_to_another() {
    let model = Model::all().remove(0);
    let mut ram = model.ram.clone();
    let mut unit = started(&model);
    let (first, _) = lend(&mut unit, &mut ram, NETWORK, 0x10_0000, &[0x5000]);
    let (second, _) = lend(&mut unit, &mut ram, DISK, 0x10_0000, &[0x6000]);
    unit.hide(NETWORK);
    unit.leave_domain(first);
    unit.leave_domain(second);
}

#[test]
#[should_panic(expected = "there is something at 0x100000")]
fn two_things_are_never_in_the_same_place() {
    let mut ram = Ram::new(true, 10);
    let mut tables = Tables::new(4, &mut ram).unwrap();
    for page in [0x5000, 0x6000] {
        _ = tables.map(0x10_0000, core::iter::once(page), READ, &mut ram);
    }
}

#[test]
fn the_interrupts_work_in_the_best_way_that_all_can_use() {
    const CHECKS: u8 = 1 << 0;
    const AVOIDS: u8 = 1 << 1;
    let narrow = Capabilities { extended: model::REST.extended & !(1 << 4), ..model::REST };
    let none = Capabilities { extended: model::REST.extended & !(1 << 3), ..model::REST };
    let checks = |flags, units: &[Capabilities]| {
        Checks::of(&dmar_tests::parse(&dmar_tests::table(flags, &[])), units.iter().copied())
    };
    let all = [model::REST, model::GRAPHICS];
    assert_eq!(checks(CHECKS, &all), Checks::All);
    assert_eq!(checks(CHECKS, &[model::REST, narrow]), Checks::OnlyNarrow);
    assert_eq!(checks(CHECKS, &[narrow, model::REST]), Checks::OnlyNarrow);
    assert_eq!(checks(CHECKS, &[none, model::REST]), Checks::Nothing);
    assert_eq!(checks(CHECKS | AVOIDS, &all), Checks::OnlyNarrow, "the firmware asks for it");
    assert_eq!(checks(CHECKS, &[model::REST, none]), Checks::Nothing);
    assert_eq!(checks(0, &all), Checks::Nothing, "the firmware says that it does not work");

    let modes = |has, was_on| {
        [Checks::All, Checks::OnlyNarrow, Checks::Nothing].map(|checks| {
            let Mode { is_x2apic, is_checked } = Mode::choose(has, was_on, checks);
            (is_x2apic, is_checked)
        })
    };
    assert_eq!(modes(false, false), [(false, true), (false, true), (false, false)]);
    assert_eq!(modes(true, false), [(true, true), (false, true), (false, false)]);
    // Sometimes nobody can go back.
    assert_eq!(modes(true, true), [(true, true), (true, false), (true, false)]);
}
