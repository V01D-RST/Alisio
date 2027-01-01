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

//! The registers of the controller (xHCI, sections 5 and 7).

use super::Speed;

/// What the driver needs of the computer. In the tests, there is something else there.
pub trait Machine {
    /// How many bytes of registers there are.
    fn size(&self) -> u64;
    fn read(&self, offset: u64) -> u32;
    fn write(&self, offset: u64, value: u32);
    /// The same for one of 64 bits, whole.
    fn write_long(&self, offset: u64, value: u64);
    /// In nanoseconds.
    fn now(&self) -> u64;
    /// Lets that time go by.
    fn rest(&self, nanoseconds: u64);
}

// From the start of the operational registers (section 5.4).
pub const COMMAND: u64 = 0x00;
pub const STATUS: u64 = 0x04;
const PAGE_SIZE: u64 = 0x08;
pub const COMMAND_RING: u64 = 0x18;
pub const DEVICES: u64 = 0x30;
pub const CONFIGURE: u64 = 0x38;
const FIRST_PORT: u64 = 0x400;
const PORT_STEP: u64 = 0x10;

// Bits of the command (section 5.4.1).
pub const RUN: u32 = 1 << 0;
pub const RESET: u32 = 1 << 1;
pub const INTERRUPTS: u32 = 1 << 2;

// Bits of the status (section 5.4.2).
pub const IS_HALTED: u32 = 1 << 0;
/// These three are cleared by writing them.
pub const HOST_ERROR: u32 = 1 << 2;
pub const HAS_EVENTS: u32 = 1 << 3;
pub const PORT_CHANGE: u32 = 1 << 4;
pub const IS_NOT_READY: u32 = 1 << 11;
pub const CONTROLLER_ERROR: u32 = 1 << 12;

// Bits of the pointer to the commands (section 5.4.5).
pub const RING_CYCLE: u64 = 1 << 0;
pub const ABORT: u64 = 1 << 2;
pub const RING_RUNS: u32 = 1 << 3;

// From the start of the runtime registers: those of the first interrupter (section 5.5.2).
pub const INTERRUPTER: u64 = 0x20;
pub const EVENT_SEGMENTS: u64 = 0x28;
pub const EVENT_TABLE: u64 = 0x30;
pub const EVENT_DEQUEUE: u64 = 0x38;
/// It is cleared by writing it.
pub const IS_PENDING: u32 = 1 << 0;
pub const IS_ENABLED: u32 = 1 << 1;
/// The driver is looking at the events, so there are no more interrupts. It is cleared by writing it.
pub const IS_BUSY: u64 = 1 << 3;

/// Bits of a port (section 5.4.8).
pub mod port {
    pub const IS_CONNECTED: u32 = 1 << 0;
    /// It is cleared by writing it.
    pub const IS_ENABLED: u32 = 1 << 1;
    pub const RESET: u32 = 1 << 4;
    pub const HAS_POWER: u32 = 1 << 9;
    pub const CONNECTION_CHANGE: u32 = 1 << 17;
    pub const WARM_RESET_CHANGE: u32 = 1 << 19;
    pub const POWER_CHANGE: u32 = 1 << 20;
    pub const RESET_CHANGE: u32 = 1 << 21;
    /// All of them. They are cleared by writing them.
    pub const CHANGES: u32 = 0x7f << 17;
    /// A device was there before, and the port needs a warm reset to see it.
    pub const WAS_ATTACHED: u32 = 1 << 24;
    pub const WARM_RESET: u32 = 1 << 31;
    /// What has to be written as it was read: all that is not an order.
    pub const KEPT: u32 = HAS_POWER | 3 << 14 | 7 << 25;

    /// The state of the link.
    pub fn link(status: u32) -> u32 {
        status >> 5 & 0xf
    }
    pub const INACTIVE: u32 = 6;
    pub const COMPLIANCE: u32 = 10;

    /// One of those of the [`Protocol`](super::Protocol).
    pub fn speed(status: u32) -> u8 {
        (status >> 10 & 0xf) as u8
    }
}

/// Some ports that behave in the same way (section 7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Protocol {
    first: u8,
    count: u8,
    /// For USB 3. Those for USB 2 are others, even if they share the connector.
    pub is_super: bool,
    /// What to ask for when something is connected there.
    pub slot_kind: u8,
    /// For each number that a port can give.
    speeds: [Option<Speed>; 16],
}

impl Protocol {
    pub fn speed(&self, number: u8) -> Option<Speed> {
        self.speeds.get(usize::from(number)).copied().flatten()
    }

    /// The opposite, for what is behind a hub.
    pub fn number(&self, speed: Speed) -> Option<u8> {
        self.speeds.iter().position(|one| *one == Some(speed)).map(|number| number as u8)
    }

    fn read(machine: &impl Machine, start: u64) -> Option<Self> {
        const NAME: u32 = u32::from_le_bytes(*b"USB ");
        let [revision, name, ports, slot] = [0, 4, 8, 12].map(|offset| machine.read(start + offset));
        let is_super = match revision >> 24 {
            2 => false,
            3 => true,
            _ => return None,
        };
        if name != NAME {
            return None;
        }
        let mut speeds = [None; 16];
        let count = u64::from(ports >> 28);
        if count == 0 {
            // Table 7-13.
            let usual = if is_super { &[(4, Speed::Super)][..] } else { &Speed::USUAL_OF_USB_2 };
            usual.iter().for_each(|(number, speed)| speeds[*number as usize] = Some(*speed));
        }
        for index in 0..count {
            let one = machine.read(start + 0x10 + 4 * index);
            let bits = u64::from(one >> 16) * 1000u64.pow(one >> 4 & 3);
            speeds[(one & 0xf) as usize] = match bits {
                _ if is_super => Some(Speed::Super),
                1_500_000 => Some(Speed::Low),
                12_000_000 => Some(Speed::Full),
                480_000_000 => Some(Speed::High),
                _ => None,
            };
        }
        let [first, count, ..] = ports.to_le_bytes();
        Some(Self { first, count, is_super, slot_kind: (slot & 0x1f) as u8, speeds })
    }
}

/// How a controller is.
#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    /// Where the other registers are.
    pub operational: u64,
    pub runtime: u64,
    pub doorbells: u64,
    /// The offset of the first extended capability, or 0.
    extended: u64,
    /// How many devices it can have.
    pub slots: u8,
    pub ports: u8,
    /// How many pages it wants for itself.
    pub spares: usize,
    /// Whether a context has 64 bytes, and not 32.
    pub has_big_contexts: bool,
    pub controls_power: bool,
    /// Whether it can use memory beyond the first 4 GiB.
    pub reaches_all: bool,
    protocols: [Option<Protocol>; 8],
}

impl Capabilities {
    /// `None` if they are not possible.
    pub fn read(machine: &impl Machine) -> Option<Self> {
        let [first, sizes, spares, _, features, doorbells, runtime] =
            [0x00, 0x04, 0x08, 0x0c, 0x10, 0x14, 0x18].map(|offset| machine.read(offset));
        let spares = (spares >> 21 & 0x1f) << 5 | spares >> 27;
        let mut new = Self {
            operational: u64::from(first & 0xff),
            runtime: u64::from(runtime & !0x1f),
            doorbells: u64::from(doorbells & !0x3),
            extended: u64::from(features >> 16) * 4,
            slots: sizes as u8,
            ports: (sizes >> 24) as u8,
            spares: spares as usize,
            has_big_contexts: features & 1 << 2 != 0,
            controls_power: features & 1 << 3 != 0,
            reaches_all: features & 1 << 0 != 0,
            protocols: [None; _],
        };
        let ends = [
            new.port(new.ports) + PORT_STEP,
            new.runtime + EVENT_DEQUEUE + 8,
            new.doorbells + 4 * (u64::from(new.slots) + 1),
        ];
        let is_possible = first != !0 && new.operational >= 0x20 && new.slots > 0 && new.ports > 0;
        if !is_possible || ends.iter().any(|end| *end > machine.size()) {
            return None;
        }
        let protocols = new.extended(machine, 2).filter_map(|start| Protocol::read(machine, start));
        let mut places = [None; 8];
        places.iter_mut().zip(protocols).for_each(|(place, protocol)| *place = Some(protocol));
        new.protocols = places;
        Some(new)
    }

    /// The offsets of the extended capabilities of that kind (section 7).
    fn extended(&self, machine: &impl Machine, kind: u32) -> impl Iterator<Item = u64> {
        /// Those that are there, and more. If they go round, this ends.
        const MOST: usize = 64;
        /// The longest that this reads.
        const LONGEST: u64 = 0x50;
        let is_there = move |offset: &u64| *offset != 0 && offset + LONGEST <= machine.size();
        let next = move |offset: &u64| {
            let next = u64::from(machine.read(*offset) >> 8 & 0xff) * 4;
            (next != 0).then_some(offset + next).filter(is_there)
        };
        let all = core::iter::successors(Some(self.extended).filter(is_there), next).take(MOST);
        all.filter(move |offset| machine.read(*offset) & 0xff == kind)
    }

    /// Where the firmware says that it is using the controller, if it can (section 7.1.1).
    pub fn legacy(&self, machine: &impl Machine) -> Option<u64> {
        self.extended(machine, 1).next()
    }

    /// The register of that port, from 1.
    pub fn port(&self, port: u8) -> u64 {
        self.operational + FIRST_PORT + PORT_STEP * (u64::from(port).saturating_sub(1))
    }

    /// `None` if nobody knows what it is for.
    pub fn protocol(&self, port: u8) -> Option<&Protocol> {
        self.protocols.iter().flatten().find(|one| port >= one.first && port - one.first < one.count)
    }

    /// Whether its pages are like those of the CPU.
    pub fn has_usual_pages(&self, machine: &impl Machine) -> bool {
        machine.read(self.operational + PAGE_SIZE) & 1 != 0
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// Registers that nobody changes.
    struct Fixed(HashMap<u64, u32>, u64);

    impl Machine for Fixed {
        fn size(&self) -> u64 {
            self.1
        }

        fn read(&self, offset: u64) -> u32 {
            assert!(offset < self.size());
            self.0.get(&offset).copied().unwrap_or(0)
        }

        fn write(&self, _: u64, _: u32) {
            unreachable!()
        }

        fn write_long(&self, _: u64, _: u64) {
            unreachable!()
        }

        fn now(&self) -> u64 {
            0
        }

        fn rest(&self, _: u64) {}
    }

    /// Like those of Intel, with the speeds of USB 2 written in another way.
    fn usual() -> HashMap<u64, u32> {
        [
            (0x00, 0x0120_0080),
            (0x04, 0x1a00_0840),
            (0x08, 0x1420_0054),
            (0x10, 0x2000_7fc1),
            (0x14, 0x3000),
            (0x18, 0x2000),
            // The firmware can be using it, and this goes on at 0x8010.
            (0x8000, 0x0001_0401),
            (0x8010, 0x0200_0802),
            (0x8014, 0x2042_5355),
            (0x8018, 0x3018_1001),
            (0x801c, 5),
            (0x8020, 0x000c_0021),
            (0x8024, 0x05dc_0012),
            (0x8028, 0x01e0_0023),
            (0x8030, 0x0320_0002),
            (0x8034, 0x2042_5355),
            (0x8038, 0x0018_0a11),
        ]
        .into()
    }

    fn with(changes: &[(u64, u32)]) -> (Fixed, Option<Capabilities>) {
        let mut registers = usual();
        registers.extend(changes.iter().copied());
        let machine = Fixed(registers, 0x1_0000);
        let capabilities = Capabilities::read(&machine);
        (machine, capabilities)
    }

    #[test]
    fn a_controller_says_how_it_is() {
        let (machine, capabilities) = with(&[]);
        let capabilities = capabilities.expect("it is right");
        assert_eq!(
            [capabilities.operational, capabilities.runtime, capabilities.doorbells],
            [0x80, 0x2000, 0x3000]
        );
        assert_eq!((capabilities.slots, capabilities.ports, capabilities.spares), (0x40, 0x1a, 0x22));
        assert!(!capabilities.has_big_contexts && !capabilities.controls_power && capabilities.reaches_all);
        assert_eq!([capabilities.port(1), capabilities.port(26)], [0x480, 0x610]);
        assert_eq!(capabilities.legacy(&machine), Some(0x8000));
        let capabilities = with(&[(0x10, 0x2000_7fcc)]).1.expect("it is right");
        assert!(capabilities.has_big_contexts && capabilities.controls_power && !capabilities.reaches_all);
    }

    #[test]
    fn each_port_has_its_protocol() {
        let capabilities = with(&[]).1.expect("it is right");
        let of = |port| capabilities.protocol(port).expect("somebody knows it");
        assert!([1, 16].iter().all(|port| !of(*port).is_super));
        assert!([17, 26].iter().all(|port| of(*port).is_super));
        assert!([0, 27, 255].iter().all(|port| capabilities.protocol(*port).is_none()));
        assert_eq!((of(1).slot_kind, of(17).slot_kind), (5, 0));
        let speeds = |port: u8| [0, 1, 2, 3, 4, 5].map(|number| of(port).speed(number));
        assert_eq!(speeds(1), [None, Some(Speed::Full), Some(Speed::Low), Some(Speed::High), None, None]);
        assert_eq!(speeds(17), [None, None, None, None, Some(Speed::Super), None], "the usual ones");
        // Without its own numbers, they are the usual ones too.
        let usual = with(&[(0x8018, 0x0018_1001)]).1.expect("it is right");
        let speeds = [1, 2, 3, 4].map(|number| usual.protocol(1).expect("it is there").speed(number));
        assert_eq!(speeds, [Some(Speed::Full), Some(Speed::Low), Some(Speed::High), None]);
        // 10 Gb/s, with a number of its own.
        let fast = with(&[(0x8038, 0x1018_0a11), (0x8040, 0x000a_4135)]).1.expect("it is right");
        let speeds = [4, 5].map(|number| fast.protocol(17).expect("it is there").speed(number));
        assert_eq!(speeds, [None, Some(Speed::Super)]);
    }

    #[test]
    fn what_is_not_possible_is_refused() {
        assert!(with(&[(0x00, !0)]).1.is_none(), "nobody is there");
        assert!(with(&[(0x04, 0x1a00_0800)]).1.is_none(), "without devices");
        assert!(with(&[(0x04, 0x0000_0840)]).1.is_none(), "without ports");
        assert!(with(&[(0x14, 0xfff0)]).1.is_none(), "too far");
        // It has 64 doorbells, and the one of the controller.
        assert!(with(&[(0x14, 0xfefc)]).1.is_some() && with(&[(0x14, 0xff00)]).1.is_none());
        assert!(with(&[(0x18, 0xffe0)]).1.is_none(), "too far");
        // The last of the ports is the last thing that there is.
        let near = [(0x10, 0xfc1), (0x14, 0x100), (0x18, 0x200)];
        let with_size = |size| {
            let mut registers = usual();
            registers.extend(near);
            Capabilities::read(&Fixed(registers, size)).is_some()
        };
        assert_eq!([0x620, 0x61f, 0x610].map(with_size), [true, false, false]);
        // The list goes round, or out of what there is.
        for next in [0x0001_ff01, 0x0001_0001] {
            let (machine, capabilities) = with(&[(0x8000, next), (0x83fc, 0x0320_ff02), (0x87f8, 0)]);
            let capabilities = capabilities.expect("the rest is right");
            assert_eq!(capabilities.legacy(&machine), Some(0x8000));
        }
        let (_, capabilities) = with(&[(0x10, 0x3fff_0001)]);
        assert!(capabilities.expect("it is right").protocol(1).is_none());
        let (_, capabilities) = with(&[(0x8010, 0x0400_0802), (0x8034, 0)]);
        let capabilities = capabilities.expect("the rest is right");
        assert!([1, 17].iter().all(|port| capabilities.protocol(*port).is_none()), "nobody knows them");
    }
}
