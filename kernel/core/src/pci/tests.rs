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

//! With devices that behave as the specification says, and with others that do not.

extern crate std;

use super::*;
use crate::random::Random;
use alloc::collections::BTreeMap;
use alloc::{vec, vec::Vec};
use core::cell::{Cell, RefCell};
use core::ops::Range;

/// The configuration of a device, with what happens when it is written.
struct Model {
    words: RefCell<BTreeMap<u16, u32>>,
    /// Which bits can change, for the words that can.
    writable: BTreeMap<u16, u32>,
    is_gone: Cell<bool>,
    /// Milliseconds since the beginning.
    now: Cell<u32>,
    /// Until when it has something pending, and until when it does not answer.
    pending_until: Cell<u32>,
    away_until: Cell<u32>,
    /// Until when nobody should look at it.
    resting_until: Cell<u32>,
    resets: Cell<u32>,
    /// Goes on using the RAM whatever it is told.
    disobeys: bool,
    /// It never comes back from a reset.
    dies: bool,
    /// Whether nothing was written since the last time that somebody read something.
    has_answered: Cell<bool>,
}

const POWER: u16 = 0x40;
const SINGLE: u16 = 0x50;
const EXPRESS: u16 = 0x70;
const TABLE: u16 = 0xb0;

impl Model {
    /// As many of the devices of the target computers: zones of 64 and 32 bits, and the four
    /// capabilities.
    fn new() -> Self {
        let words = BTreeMap::from([
            (0x00, 0x11e8_1234),
            (0x04, 0x0010_0000),
            (0x08, 0x0108_0210),
            (0x10, 0xfe00_0004), // 64 bits: 0x8_fe00_0000
            (0x14, 0x0000_0008),
            (0x18, 0xc000_0000), // 32 bits
            (0x1c, 0x0000_e001), // ports
            (0x34, POWER.into()),
            (0x3c, 0x0000_010b),
            (POWER, 0x0003_0001 | u32::from(SINGLE) << 8),
            (SINGLE, 0x0180_0005 | u32::from(EXPRESS) << 8),
            (EXPRESS, 0x0002_0010 | u32::from(TABLE) << 8),
            (EXPRESS + 4, 1 << 28),
            (EXPRESS + 8, 0x0000_2810),
            (EXPRESS + 0x10, 0x1043_0040),
            (TABLE, 0x0020_0011),
            (TABLE + 4, 0x0000_2000),
        ]);
        let writable = BTreeMap::from([
            (0x04, 0x0547),
            (0x0c, 0xff),
            (0x10, 0xffff_c000), // 16 KiB
            (0x14, 0xffff_ffff),
            (0x18, 0xfff0_0000), // 1 MiB
            (0x1c, 0xffff_ff00),
            (0x3c, 0xff),
            (POWER + 4, 0x0103),
            (SINGLE, 0x0071_0000),
            (SINGLE + 4, 0xffff_fffc),
            (SINGLE + 8, 0xffff_ffff),
            (SINGLE + 12, 0xffff),
            (SINGLE + 16, 1),
            (EXPRESS + 8, 0x7fff),
            (EXPRESS + 0x10, 0x0143),
            (EXPRESS + 0x28, 0x001f),
            (TABLE, 0xc000_0000),
        ]);
        Self {
            words: words.into(),
            writable,
            is_gone: false.into(),
            now: 0.into(),
            pending_until: 0.into(),
            away_until: 0.into(),
            resting_until: 0.into(),
            resets: 0.into(),
            disobeys: false,
            dies: false,
            has_answered: true.into(),
        }
    }

    /// Without the capability that is at `at`.
    fn without(self, at: u16) -> Self {
        {
            let mut words = self.words.borrow_mut();
            let next = words[&at] >> 8 & 0xff;
            let before = words.iter().find_map(|(place, word)| {
                (*place >= 0x40 && u32::from(at) == word >> 8 & 0xff).then_some(*place)
            });
            match before {
                Some(place) => {
                    let word = words.get_mut(&place).unwrap();
                    *word = *word & !0xff00 | next << 8;
                }
                None => {
                    words.insert(0x34, next);
                }
            }
        }
        self
    }

    fn with(self, at: u16, value: u32) -> Self {
        self.words.borrow_mut().insert(at, value);
        self
    }

    fn can_write(mut self, at: u16, bits: u32) -> Self {
        self.writable.insert(at, bits);
        self
    }

    fn at(&self, at: u16) -> u32 {
        self.words.borrow().get(&at).copied().unwrap_or(0)
    }

    /// It loses all that can be written.
    fn reset(&self) {
        for (at, word) in self.words.borrow_mut().iter_mut() {
            *word &= !self.writable.get(at).unwrap_or(&0);
        }
    }

    fn sleep(&self) -> impl Fn(u32) {
        |time| self.now.set(self.now.get() + time)
    }

    fn check(&self, offset: u16) {
        assert!(offset.is_multiple_of(4) && offset < <&Self>::SIZE);
        assert!(self.now.get() >= self.resting_until.get(), "it needs more time");
    }

    /// It does not answer for a while, and for even longer nobody should ask.
    fn rest(&self, away: u32, resting: u32) {
        self.away_until.set(self.now.get() + away);
        self.resting_until.set(self.now.get() + resting);
    }
}

impl Config for &Model {
    fn read(&self, offset: u16) -> u32 {
        self.check(offset);
        self.has_answered.set(true);
        if self.is_gone.get() || self.now.get() < self.away_until.get() {
            return u32::MAX;
        }
        let is_pending = offset == EXPRESS + 8 && self.now.get() < self.pending_until.get();
        self.at(offset) | if is_pending { 1 << 21 } else { 0 }
    }

    fn write(&self, offset: u16, value: u32) {
        self.check(offset);
        self.has_answered.set(false);
        if self.is_gone.get() || self.now.get() < self.away_until.get() {
            return;
        }
        if offset == EXPRESS + 8 && value & 1 << 15 != 0 {
            assert_eq!(self.at(0x04) & 4, 0, "reset while it was using the RAM");
            self.reset();
            self.resets.set(self.resets.get() + 1);
            self.is_gone.set(self.dies);
            self.rest(150, 100);
            return;
        }
        if [SINGLE + 4, SINGLE + 8].contains(&offset) {
            assert_eq!(self.at(SINGLE) >> 16 & 1, 0, "the device can be using it");
        }
        let (version, kind) = (self.at(EXPRESS) >> 16 & 0xf, self.at(EXPRESS) >> 20 & 0xf);
        let is_missing = match offset.wrapping_sub(EXPRESS) {
            0x10 => kind == 9,
            0x28 => version < 2,
            0x30 => version < 2 || kind == 9,
            _ => false,
        };
        assert!(!is_missing, "that is of something else");
        let writable = self.writable.get(&offset).copied().unwrap_or(0);
        let mut new = self.at(offset) & !writable | value & writable;
        if (0x10..0x28).contains(&offset) && new != self.at(offset) {
            assert_eq!(self.at(0x04) & 3, 0, "it answers at addresses that are not its own");
        }
        let wakes_up = offset == POWER + 4 && self.at(offset) & 3 == 3 && new & 3 == 0;
        if wakes_up && self.at(offset) & 8 == 0 {
            self.reset();
            self.rest(5, 10);
        }
        if self.disobeys && offset == 0x04 {
            new |= 4;
        }
        self.words.borrow_mut().insert(offset, new);
    }
}

/// Whether it can use the RAM and interrupt.
fn can_act(model: &Model) -> bool {
    model.at(0x04) & 4 != 0
}

const PLACE: Place = Place { segment: 0, bus: 0, device: 0, function: 0 };

#[test]
fn each_place_has_its_own_configuration() {
    let place = |bus, device, function| Place { segment: 0, bus, device, function };
    assert_eq!(place(0, 0, 1).offset(), 0x1000);
    assert_eq!(place(0, 1, 0).offset(), 0x8000);
    assert_eq!(place(1, 0, 0).offset(), 0x10_0000);
    assert_eq!(place(0xff, 0x1f, 7).offset(), 0xfff_f000);
    assert_eq!(place(0x3b, 0x1f, 3).signature(), 0x3bfb);
    assert_eq!(place(0, 2, 0).signature(), 0x10);
    assert_eq!(Place::signed(0, 0x3bfb), place(0x3b, 0x1f, 3));
    assert_eq!(Place::signed(7, 0x10), Place { segment: 7, ..place(0, 2, 0) });
}

#[test]
fn places_are_written_as_everywhere_else() {
    assert_eq!(std::format!("{}", Place { segment: 0, bus: 0x3b, device: 0x1f, function: 3 }), "3b:1f.3");
    assert_eq!(std::format!("{}", Place { segment: 1, ..PLACE }), "0001:00:00.0");
}

#[test]
fn a_device_says_what_it_is() {
    let model = Model::new();
    let identity = Function(&model).identity().unwrap();
    assert_eq!(identity, Identity { vendor: 0x1234, model: 0x11e8, class: 0x01_0802 });
    assert_eq!(std::format!("{identity}"), "1234:11e8 010802");
    model.is_gone.set(true);
    assert_eq!(Function(&model).identity(), None);
}

/// A computer: what each place says, as its first words.
#[derive(Default)]
pub struct Computer(BTreeMap<Place, BTreeMap<u16, u32>>);

impl Computer {
    pub const DEVICE: u32 = 0;
    const SEVERAL: u32 = 0x80_0000;

    pub fn add(&mut self, bus: u8, device: u8, function: u8, header: u32) -> &mut BTreeMap<u16, u32> {
        let id = u32::from(bus) << 24 | u32::from(device) << 16 | 0x8086;
        let words = BTreeMap::from([(0x00, id), (0x0c, header)]);
        self.0.entry(Place { segment: 0, bus, device, function }).insert_entry(words).into_mut()
    }

    /// As those of the first ones, that say nothing of PCI Express.
    pub fn bridge(&mut self, bus: u8, device: u8, behind: u8) -> &mut BTreeMap<u16, u32> {
        let words = self.add(bus, device, 0, 0x1_0000);
        words.insert(0x18, 0xff << 16 | u32::from(behind) << 8 | u32::from(bus));
        words
    }

    /// One of PCI Express, of that kind.
    pub fn port(&mut self, bus: u8, device: u8, behind: u8, kind: u32) {
        let words = self.bridge(bus, device, behind);
        words.extend([(0x04, 0x10_0000), (0x34, 0x40), (0x40, kind << 20 | 0x10)]);
    }

    pub fn all(&self, buses: RangeInclusive<u8>) -> Vec<Found<Words<'_>>> {
        let mut asked = BTreeMap::new();
        let config = |place| {
            let times: &mut u32 = asked.entry(place).or_default();
            *times += 1;
            assert_eq!(*times, 1, "{place} again");
            Some(Words(self.0.get(&place)))
        };
        find_all(0, buses, config)
    }

    fn find_all(&self, buses: RangeInclusive<u8>) -> Vec<(u8, u8, u8, Option<usize>)> {
        let found = self.all(buses);
        found.iter().map(|f| (f.place.bus, f.place.device, f.place.function, f.behind)).collect()
    }
}

pub struct Words<'a>(Option<&'a BTreeMap<u16, u32>>);

impl Config for Words<'_> {
    fn read(&self, offset: u16) -> u32 {
        self.0.map_or(u32::MAX, |words| words.get(&offset).copied().unwrap_or(0))
    }

    fn write(&self, _: u16, _: u32) {
        panic!("looking must not change anything");
    }
}

#[test]
fn all_the_functions_of_a_bus_are_found() {
    let mut computer = Computer::default();
    computer.add(0, 0, 0, Computer::DEVICE);
    computer.add(0, 0, 1, Computer::DEVICE); // it does not say that it has more than one
    computer.add(0, 2, 1, Computer::SEVERAL); // without the first there are no others
    // What counts is what the first one says.
    for (function, header) in [(0, Computer::SEVERAL), (3, Computer::DEVICE), (7, Computer::SEVERAL)] {
        computer.add(0, 31, function, header);
    }
    assert_eq!(
        computer.find_all(0..=0xff),
        [(0, 0, 0, None), (0, 31, 0, None), (0, 31, 3, None), (0, 31, 7, None)]
    );
}

#[test]
fn bridges_lead_to_other_buses() {
    let mut computer = Computer::default();
    computer.bridge(0, 1, 5);
    computer.add(0, 2, 0, Computer::DEVICE);
    computer.bridge(5, 3, 6);
    computer.add(5, 4, 0, Computer::DEVICE);
    computer.add(6, 0, 0, Computer::DEVICE);
    computer.add(7, 0, 0, Computer::DEVICE); // nobody leads there
    assert_eq!(
        computer.find_all(0..=0xff),
        [(0, 1, 0, None), (0, 2, 0, None), (5, 3, 0, Some(0)), (5, 4, 0, Some(0)), (6, 0, 0, Some(2))]
    );
    assert_eq!(computer.find_all(0..=5).len(), 4, "only the buses of this group");
}

#[test]
fn a_cable_only_has_one_device() {
    for (kind, count) in [(4, 1), (6, 1), (5, 2), (7, 2)] {
        let mut computer = Computer::default();
        computer.port(0, 0, 1, kind);
        computer.add(1, 0, 0, Computer::DEVICE);
        computer.add(1, 1, 0, Computer::DEVICE);
        assert_eq!(computer.find_all(0..=0xff).len(), 1 + count, "{kind}");
    }
}

#[test]
fn says_where_each_bridge_leads_and_whether_it_hides_who_is_there() {
    let mut computer = Computer::default();
    computer.add(0, 0, 0, Computer::DEVICE);
    computer.bridge(0, 1, 9);
    for kind in 4..=8 {
        computer.port(0, kind, kind, kind.into());
    }
    let found: Vec<_> = computer.all(0..=0).iter().map(|found| found.leads_to).collect();
    let way = |bus, has_one, hides_who| Some(Way { bus, has_one, hides_who });
    // Ports of the computer, and both ends of a switch. What is behind the others can be of the old buses.
    assert_eq!(
        found,
        [
            None,
            way(9, false, true),
            way(4, true, false),
            way(5, false, false),
            way(6, true, false),
            way(7, false, true),
            way(8, false, true)
        ]
    );
}

#[test]
fn bridges_that_lead_back_do_not_matter() {
    let mut computer = Computer::default();
    computer.bridge(0, 1, 0); // also what one says that the firmware did not prepare
    computer.bridge(0, 2, 1);
    computer.bridge(0, 3, 1);
    computer.bridge(1, 0, 0);
    assert_eq!(computer.find_all(0..=0xff).len(), 4);
}

#[test]
fn zones_are_where_the_firmware_left_them() {
    let model = Model::new();
    let addresses = Function(&model).zone_addresses();
    assert_eq!(addresses, [Some(0x8_fe00_0000), None, Some(0xc000_0000), None, None, None]);
    // The upper half of an address is not another one.
    let model = Model::new().with(0x14, 0x40);
    assert_eq!(Function(&model).zone_addresses()[..2], [Some(0x40_fe00_0000), None]);
    // Of the last one, there is no room for the other half.
    let model = Model::new().with(0x24, 0x1234_0004);
    assert_eq!(Function(&model).zone_addresses()[5], None);
    // Bridges only have two.
    let model = Model::new().with(0x0c, 0x1_0000);
    assert_eq!(Function(&model).zone_addresses(), [Some(0x8_fe00_0000), None, None, None, None, None]);
}

#[test]
fn a_device_is_turned_on_without_letting_it_act() {
    let model = Model::new().with(0x04, 0x0010_0007).with(SINGLE, 0x0181_7005).with(TABLE, 0x8020_0011);
    let function = Function(&model);
    let before = [0x10, 0x14, 0x18, 0x1c].map(|at| model.at(at));
    let zones = function.turn_on(model.sleep()).unwrap();
    let zone = |address, size| Some(Zone { address, size });
    assert_eq!(zones, [zone(0x8_fe00_0000, 0x4000), None, zone(0xc000_0000, 0x10_0000), None, None, None]);
    assert_eq!([0x10, 0x14, 0x18, 0x1c].map(|at| model.at(at)), before);
    // Its registers answer. It does not use the RAM, the ports nor any way to interrupt.
    assert_eq!(model.at(0x04), 0x0010_0402);
    assert_eq!((model.at(SINGLE) >> 16 & 1, model.at(TABLE) >> 31), (0, 0));
    assert!(!can_act(&model));
    let bridges = [Model::new(), Model::new().with(0x04, 0x0010_0003)];
    function.let_act(&bridges.each_ref().map(Function));
    assert_eq!(model.at(0x04), 0x0010_0406);
    assert!(can_act(&model));
    // What it sends goes through all of them, which keep the rest.
    assert_eq!(bridges.map(|bridge| bridge.at(0x04)), [0x0010_0006, 0x0010_0007]);
}

#[test]
fn zones_that_cannot_be_right_are_left_out() {
    let mut model = Model::new().with(0x10, 0xfe00_1004); // it is not a multiple of its size
    for no_size in [0x0010_0000, 0xffd0_0000] {
        model.writable.insert(0x18, no_size);
        assert_eq!(Function(&model).turn_on(model.sleep()).unwrap(), [None; ZONES], "{no_size:#x}");
    }
}

#[test]
fn zones_beyond_all_memory_are_left_out() {
    let zone = |address: u64, size: u64| {
        let mut model = Model::new();
        for (at, value) in [(0x10, address as u32 | 4), (0x14, (address >> 32) as u32)] {
            model = model.with(at, value);
        }
        model.writable.insert(0x10, !(size as u32 - 1) & !0xf);
        model.writable.insert(0x14, u32::MAX);
        Function(&model).turn_on(model.sleep()).unwrap()[0]
    };
    const SIZE: u64 = 1 << 20;
    let last = (1 << 46) - SIZE;
    assert_eq!(zone(last, SIZE), Some(Zone { address: last, size: SIZE }));
    for address in [1 << 46, 1 << 52, 1 << 63, 0u64.wrapping_sub(SIZE)] {
        assert_eq!(zone(address, SIZE), None, "{address:#x}");
    }
}

#[test]
fn a_driver_gets_whole_pages_but_not_those_of_others() {
    const START: u64 = 0xfe00_0000;
    let pages = |address, size, hidden: core::ops::Range<u64>, others: &[u64]| {
        let pages = Zone { address, size }.pages(&hidden, others)?;
        Some(pages.map(|page| page.map(|page| (page - START) / 0x1000)).collect::<Vec<_>>())
    };
    let all = |address, size| pages(address, size, 0..0, &[]).unwrap();
    assert_eq!(all(START, 0x3000), [Some(0), Some(1), Some(2)]);
    // Those that are smaller than a page.
    assert_eq!(all(START, 0x100), [Some(0)]);
    assert_eq!(all(START + 0x1f00, 0x100), [Some(1)]);

    let hiding = |start, end| pages(START, 0x4000, START + start..START + end, &[]).unwrap();
    assert_eq!(hiding(0x1000, 0x2000), [Some(0), None, Some(2), Some(3)]);
    assert_eq!(hiding(0x1ff0, 0x2010), [Some(0), None, None, Some(3)]);
    assert_eq!(hiding(0, 0x10), [None, Some(1), Some(2), Some(3)]);
    assert_eq!(hiding(0x4000, 0x4010), all(START, 0x4000), "it is in another zone");
    // Or it is, but in the same page.
    assert_eq!(pages(START, 0x100, START + 0x800..START + 0x810, &[]), Some(vec![None]));

    let with = |address, size, other| pages(address, size, 0..0, &[1, other]);
    for other in [START, START + 0x100, START + 0xf00] {
        assert_eq!(with(START, 0x100, other), None, "{other:#x}");
        assert_eq!(with(START + 0x200, 0x100, other), None, "{other:#x}");
    }
    assert_eq!(with(START, 0x2000, START + 0x1800), None);
    for other in [START - 0x100, START + 0x1000] {
        assert_eq!(with(START, 0x100, other), Some(vec![Some(0)]), "{other:#x}");
    }
}

#[test]
fn a_sleeping_device_wakes_up_as_it_was() {
    for keeps_all in [false, true] {
        let model = Model::new().with(POWER + 4, if keeps_all { 0x000b } else { 0x0003 });
        let before = [0x10, 0x14, 0x18, 0x3c, EXPRESS + 8, EXPRESS + 0x10].map(|at| (at, model.at(at)));
        assert!(Function(&model).turn_on(model.sleep()).unwrap()[0].is_some());
        assert_eq!(model.at(POWER + 4) & 3, 0);
        assert!(model.now.get() >= 10);
        for (at, value) in before {
            assert_eq!(model.at(at), value, "{at:x}");
        }
    }
    let awake = Model::new();
    Function(&awake).turn_on(awake.sleep());
    assert_eq!(awake.now.get(), 0);
}

#[test]
fn nobody_can_turn_on_what_is_gone() {
    let model = Model::new();
    model.is_gone.set(true);
    assert_eq!(Function(&model).turn_on(model.sleep()), None);
    assert_eq!(Function(&model).stop(model.sleep()), Ok(Left::Gone));
    assert_eq!(Function(&model).messages(&ALL_ZONES), None);
    assert_eq!(Function(&model).zone_addresses(), [None; ZONES]);
    // It can also go away while it wakes up.
    let model = Model::new().with(POWER + 4, 0x0003);
    let leave = |time| {
        model.sleep()(time);
        model.is_gone.set(true);
    };
    assert_eq!(Function(&model).turn_on(leave), None);
}

/// With room for whatever they have.
const ALL_ZONES: [Option<Zone>; ZONES] = [Some(Zone { address: 0, size: 1 << 40 }); ZONES];

/// Turned on, using the RAM and interrupting in both ways.
fn working(model: &Model) -> Function<&Model> {
    let function = Function(model);
    function.turn_on(model.sleep()).unwrap();
    function.find_table().unwrap().set(&function, true);
    function.find_single().unwrap().start(&function, Message::to(0, 0x40));
    function.let_act(&[]);
    function
}

#[test]
fn a_device_that_can_be_reset_is() {
    let model = Model::new();
    let function = working(&model);
    let kept = [0x10, 0x14, 0x18, 0x3c, EXPRESS + 8, EXPRESS + 0x10].map(|at| (at, model.at(at)));
    model.pending_until.set(model.now.get() + 50);
    assert_eq!(function.stop(model.sleep()), Ok(Left::Reset));
    assert_eq!(model.resets.get(), 1);
    assert!((200..1000).contains(&model.now.get()), "{}", model.now.get());
    for (at, value) in kept {
        assert_eq!(model.at(at), value, "{at:x}");
    }
    assert_eq!(model.at(0x04), 0x0010_0400);
    assert_eq!((model.at(SINGLE) >> 16 & 1, model.at(TABLE) >> 31), (0, 0));
    // And the next driver can use it.
    assert!(function.turn_on(model.sleep()).unwrap()[0].is_some());
}

/// The first ones had fewer registers, and those that are inside the chipset, without any cable, do not have
/// all of them either. What is in their place is of something else.
#[test]
fn devices_with_fewer_registers_are_reset_too() {
    for (version, kept) in
        [(0x0001, &[8, 0x10][..]), (0x0091, &[8]), (0x0092, &[8, 0x28]), (0x0002, &[8, 0x10, 0x28])]
    {
        let word = version << 16 | u32::from(TABLE) << 8 | 0x10;
        let model = Model::new().with(EXPRESS, word).with(EXPRESS + 0x28, 0x0005);
        let function = working(&model);
        let kept: Vec<_> = kept.iter().map(|at| (EXPRESS + at, model.at(EXPRESS + at))).collect();
        assert_eq!(function.stop(model.sleep()), Ok(Left::Reset));
        for (at, value) in kept {
            assert_eq!(model.at(at), value, "{version:x} {at:x}");
        }
    }
}

#[test]
fn a_device_that_cannot_be_reset_is_left_quiet() {
    for model in [Model::new().with(EXPRESS + 4, 0), Model::new().without(EXPRESS)] {
        let function = working(&model);
        assert_eq!(function.stop(model.sleep()), Ok(Left::Quiet));
        assert_eq!((model.resets.get(), model.now.get()), (0, 0));
        assert_eq!(model.at(0x04), 0x0010_0400);
        assert_eq!((model.at(SINGLE) >> 16 & 1, model.at(TABLE) >> 31), (0, 0));
        assert!(function.turn_on(model.sleep()).is_some());
    }
}

#[test]
fn what_was_pending_is_waited_for() {
    let model = Model::new().with(EXPRESS + 4, 0);
    let function = working(&model);
    model.pending_until.set(900);
    assert_eq!(function.stop(model.sleep()), Ok(Left::Quiet));
    assert!((900..1200).contains(&model.now.get()), "{}", model.now.get());
}

#[test]
fn a_device_that_does_not_stop_is_noticed() {
    let model = Model { disobeys: true, ..Model::new() };
    assert_eq!(working(&model).stop(model.sleep()), Err(StillActive));
    assert_eq!(model.resets.get(), 0);
    // It never ends what it was doing, not even when it is reset.
    for capabilities in [0, 1 << 28] {
        let model = Model::new().with(EXPRESS + 4, capabilities);
        let function = working(&model);
        model.pending_until.set(u32::MAX);
        assert_eq!(function.stop(model.sleep()), Err(StillActive));
        assert!(model.now.get() < 10_000);
    }
    // Unless the reset is what stops it.
    let model = Model::new();
    let function = working(&model);
    model.pending_until.set(1050);
    assert_eq!(function.stop(model.sleep()), Ok(Left::Reset));
}

#[test]
fn a_device_can_go_away_at_any_moment() {
    let model = Model { dies: true, ..Model::new() };
    assert_eq!(working(&model).stop(model.sleep()), Ok(Left::Gone));
    assert!(model.now.get() < 10_000);
}

#[test]
fn the_best_way_to_interrupt_is_chosen() {
    let model = Model::new();
    let Some(Messages::Table(table)) = Function(&model).messages(&ALL_ZONES) else { panic!("a table") };
    assert_eq!((table.count, table.zone, table.offset), (33, 0, 0x2000));
    assert_eq!(table.range(), 0x2000..0x2210);
    let Some(Messages::Single(single)) = Function(&model).messages(&[None; ZONES]) else { panic!("one") };
    assert!(single.is_wide && single.can_silence);
    // A table has to be somewhere.
    for (size, place, is_right) in
        [(0x2210, 0x2000, true), (0x2200, 0x2000, false), (1 << 20, 0x2001, false), (1 << 20, 0x2007, false)]
    {
        let model = Model::new().with(TABLE + 4, place);
        let mut zones = [None; ZONES];
        zones[0] = Some(Zone { address: 0xc000_0000, size });
        let messages = Function(&model).messages(&zones).unwrap();
        assert_eq!(matches!(messages, Messages::Table(_)), is_right);
    }
    let model = Model::new().with(TABLE + 4, 0x2002);
    let table = Function(&model).find_table().unwrap();
    assert_eq!((table.zone, table.offset), (2, 0x2000));
    // The firmware can have silenced all of it.
    let model = Model::new().with(TABLE, 0x4020_0011);
    table.set(&Function(&model), true);
    assert_eq!(model.at(TABLE), 0x8020_0011);
    let model = Model::new().without(TABLE);
    assert_eq!(Function(&model).messages(&ALL_ZONES), Some(Messages::Single(single)));
    let model = Model::new().without(TABLE).without(SINGLE);
    assert_eq!(Function(&model).messages(&ALL_ZONES), None);
}

#[test]
fn a_message_goes_to_one_cpu() {
    let message = Message::to(0x23, 0x51);
    assert_eq!((message.address, message.data), (0xfee2_3000, 0x51));
}

#[test]
fn a_single_message_is_told_where_to_go() {
    // The four forms that it can have, and where the number goes in each one.
    for (control, number, silent) in
        [(0x0180, 12, Some(16)), (0x0080, 12, None), (0x0100, 8, Some(12)), (0x0000, 8, None)]
    {
        // It can have four, and somebody was using all of them.
        let word = (control | 0x25) << 16 | u32::from(EXPRESS) << 8 | 5;
        let model = Model::new().without(TABLE).with(SINGLE, word).with(SINGLE + 8, 0xffff);
        // The last driver left it silent.
        let model = if let Some(at) = silent { model.with(SINGLE + at, 1) } else { model };
        let function = Function(&model);
        let single = function.find_single().unwrap();
        let message = Message::to(1, 0x40);
        single.start(&function, message);
        let is_on = || model.at(SINGLE) >> 16 & 0x71 == 1;
        assert!(is_on());
        assert_eq!(silent.map_or(0, |at| model.at(SINGLE + at)), 0);
        assert_eq!(model.at(SINGLE + 4), message.address);
        assert_eq!(model.at(SINGLE + number), message.data);
        if number == 12 {
            assert_eq!(model.at(SINGLE + 8), 0, "the upper half of the address");
        }
        for is_silent in [true, false, true, false] {
            single.silence(&function, is_silent);
            assert!(model.has_answered.get(), "something can be on its way");
            assert_eq!(is_on(), silent.is_some() || !is_silent);
            if let Some(at) = silent {
                assert_eq!(model.at(SINGLE + at) & 1, is_silent.into());
            }
        }
    }
}

#[test]
fn a_device_that_does_not_stop_asking_is_silenced() {
    let mut attention = Attention::default();
    assert_eq!(attention.on_interrupt(), Reaction::Tell);
    assert!(!attention.on_wait(), "nothing was lost");
    assert_eq!(attention.on_interrupt(), Reaction::Tell);
    assert_eq!(attention.on_interrupt(), Reaction::Silence);
    for _ in 0..10 {
        assert_eq!(attention.on_interrupt(), Reaction::Ignore);
    }
    assert!(attention.on_wait());
    assert!(!attention.on_wait());
    assert_eq!(attention.on_interrupt(), Reaction::Tell);
}

/// Whatever a device says, looking at it ends.
#[test]
fn nonsense_does_not_matter() {
    let mut random = Random(5);
    for _ in 0..20_000 {
        let model = Model::new();
        for at in (0..256).step_by(4) {
            if random.below(3) == 0 {
                model.words.borrow_mut().insert(at, random.next() as u32);
            }
        }
        let function = Function(&model);
        function.leads_to();
        function.zone_addresses();
        let _ = function
            .messages(&function.zone_addresses().map(|a| a.map(|address| Zone { address, size: 64 })));
    }
    // Lists that are not there, or that start in something else.
    let model = Model::new().with(0x04, 0);
    assert_eq!(Function(&model).messages(&ALL_ZONES), None);
    let model = Model::new().with(0x34, 0x2c).with(0x2c, 0x11);
    assert_eq!(Function(&model).messages(&ALL_ZONES), None);
    // Lists that never end.
    for next in [0x40, 0x41, 0x50] {
        let model = Model::new().with(0x34, 0x40).with(0x40, next << 8 | 0xff).with(0x50, 0x40ff);
        assert_eq!(Function(&model).messages(&ALL_ZONES), None);
    }
}

#[test]
fn a_page_with_messages_and_registers_can_be_given_if_messages_are_checked() {
    let table = |offset, count: u32| {
        let model = Model::new().with(TABLE, (count - 1) << 16 | 0x11).with(TABLE + 4, offset);
        Function(&model).find_table().unwrap()
    };
    let zone = Zone { address: 0x10_0000, size: 0x4000 };
    let hidden = |table: Table| (table.hidden(&zone, false), table.hidden(&zone, true));
    let count = |hidden: Range<u64>| zone.pages(&hidden, &[]).unwrap().flatten().count();
    // With other registers in the only page, before and after.
    let one = table(0x2040, 4);
    let (all, shared) = hidden(one);
    assert_eq!(all, 0x10_2040..0x10_2080);
    assert_eq!((count(all), count(shared.clone())), (3, 4));
    assert!(shared.start <= shared.end, "{shared:x?}");
    assert_eq!(one.pages(&zone), 0x10_2000..0x10_3000);
    // One and a half pages: from the middle of one, and until the middle of another.
    assert_eq!(hidden(table(0x2800, 0x180)), (0x10_2800..0x10_4000, 0x10_3000..0x10_4000));
    assert_eq!(hidden(table(0x2000, 0x180)), (0x10_2000..0x10_3800, 0x10_2000..0x10_3000));
    assert_eq!(table(0x2800, 0x100).pages(&zone), 0x10_2000..0x10_4000);
    assert_eq!(count(hidden(table(0x2800, 0x100)).1), 4);
    // In a zone that is smaller than a page.
    let (small, one) = (Zone { address: 0x10_0400, size: 0x400 }, table(0, 4));
    let count = |are_checked| small.pages(&one.hidden(&small, are_checked), &[]).unwrap().flatten().count();
    assert_eq!((count(false), count(true)), (0, 1));
    assert_eq!(one.pages(&small), 0x10_0000..0x10_1000);
}

#[test]
fn what_devices_say_to_each_other_goes_through_the_unit() {
    const ACCESS_CONTROL: u16 = 0x148;
    let bridge = |can: u32| {
        Model::new()
            .with(0x100, 0x1481_0001) // something else goes first
            .with(ACCESS_CONTROL, 0x0001_000d)
            .with(ACCESS_CONTROL + 4, can)
            .can_write(ACCESS_CONTROL + 4, 0x7f << 16)
    };
    // All, and only a part of it. Nothing else can change.
    for (can, expected) in [(0x7f, 0x1d), (0x0f, 0x0d), (0x20, 0)] {
        let model = bridge(can);
        Function(&model).keep_apart();
        assert_eq!(model.at(ACCESS_CONTROL + 4), can | expected << 16);
    }
    let model = bridge(0x7f).with(ACCESS_CONTROL + 4, 0x0040_007f);
    Function(&model).keep_apart();
    assert_eq!(model.at(ACCESS_CONTROL + 4), 0x005d_007f, "what the firmware chose stays");
    // Those without it, those that lead back to the beginning, and one whose maker has the same number.
    let empty = Model::new().with(0, 0x1234_000d).with(4, 0x7f).can_write(4, 0x7f << 16);
    for model in
        [Model::new(), Model::new().with(0x100, 0x1001_0001), Model::new().with(0x100, u32::MAX), empty]
    {
        let before = model.words.borrow().clone();
        Function(&model).keep_apart();
        assert_eq!(*model.words.borrow(), before);
    }
}

#[test]
fn a_line_can_send_the_same_as_a_device() {
    // To the CPU in the highest bits.
    assert_eq!(Message::to(0x12, 0x51).from_line(false), 0x1200_0000_0000_0051);
    assert_eq!(Message::to(0xfe, 0xef).from_line(true), 0xfe00_0000_0000_20ef);
    // Through an IOMMU: the number of the entry from bit 49, what tells that it is one, and the highest bit
    // of the number.
    let through = |index: u32| Message { address: 0xfee0_0010 | index << 5 | index >> 15 << 2, data: 0 };
    assert_eq!(through(0x51).from_line(false), 0x00a3_0000_0000_0000);
    assert_eq!(through(0x7fff).from_line(true), 0xffff_0000_0000_2000);
    assert_eq!(Message { address: 0xfee0_0014, data: 0 }.from_line(false), 0x0001_0000_0000_0800);
}
