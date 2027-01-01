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

//! How to tell the controller what a device is like (xHCI, sections 4.5 and 6.2).

use super::blocks::Slot;
use super::memory::{Shared, split};

/// One for the device and 31 for its endpoints.
const CONTEXTS: usize = 32;

/// What there is in the slot of a device (section 6.2.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotContext {
    /// Through which port of each hub: 4 bits for each one, the nearest to the controller first.
    pub route: u32,
    /// As the port says.
    pub speed: u8,
    /// The port of the controller.
    pub port: u8,
    /// The last of its endpoints that has a context.
    pub last: u8,
    pub hub: Option<HubTraits>,
    /// The hub that speaks to this device at its speed, and through which port.
    pub translator: Option<(Slot, u8)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HubTraits {
    pub ports: u8,
    /// How long it needs between two slow messages, as it says.
    pub think_time: u8,
}

impl SlotContext {
    pub fn words(&self) -> [u32; 4] {
        let [ports, think_time] = self.hub.map_or([0; 2], |hub| [hub.ports, hub.think_time]);
        let (slot, port) = self.translator.unwrap_or_default();
        [
            self.route
                | u32::from(self.speed) << 20
                | u32::from(self.hub.is_some()) << 26
                | u32::from(self.last) << 27,
            u32::from(self.port) << 16 | u32::from(ports) << 24,
            u32::from(slot) | u32::from(port) << 8 | u32::from(think_time) << 16,
            0,
        ]
    }
}

/// What an endpoint does (table 6-9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    BulkOut = 2,
    InterruptOut = 3,
    Control = 4,
    BulkIn = 6,
    InterruptIn = 7,
}

impl Kind {
    /// It moves a lot of data, whenever there is time.
    pub fn is_bulk(self) -> bool {
        matches!(self, Self::BulkIn | Self::BulkOut)
    }
}

/// (section 6.2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndpointContext {
    pub kind: Kind,
    /// In bytes.
    pub max_packet: u16,
    /// How many of them in a row, without the first one.
    pub burst: u8,
    /// The controller looks at it each time that this passes: 125 µs, twice for each unit.
    pub interval: u8,
    /// How many bytes it can have each time, for those with an interval.
    pub payload: u16,
    /// Of its ring, whose cycle must be 1.
    pub ring: u64,
}

impl EndpointContext {
    pub fn words(&self) -> [u32; 5] {
        /// After as many mistakes in a row, the controller gives it up.
        const ERRORS: u32 = 3;
        // Section 4.14.1.1.
        let average = match self.kind {
            Kind::Control => 8,
            Kind::BulkIn | Kind::BulkOut => 3 * 1024,
            Kind::InterruptIn | Kind::InterruptOut => u32::from(self.max_packet),
        };
        let [low, high] = split(self.ring | 1);
        [
            u32::from(self.interval) << 16,
            ERRORS << 1
                | (self.kind as u32) << 3
                | u32::from(self.burst) << 8
                | u32::from(self.max_packet) << 16,
            low,
            high,
            average | u32::from(self.payload) << 16,
        ]
    }
}

/// The context that the control endpoint has.
pub const CONTROL: u8 = 1;

/// What the controller has to know from now on. Those that change are the slot, always, and each of the
/// endpoints, with the number of its context.
pub struct Input<'a, E> {
    pub slot: &'a SlotContext,
    pub endpoints: E,
    /// The controller already has those endpoints, and it has to forget all about them before.
    pub replaces: bool,
}

/// Writes that (section 6.2.5). `size` is that of a context.
pub fn write_input(
    shared: &Shared,
    place: usize,
    size: usize,
    input: Input<impl IntoIterator<Item = (u8, EndpointContext)>>,
) {
    shared.clear(place..place + input_size(size));
    let mut changed = 0;
    shared.write_all(place + size, &input.slot.words());
    for (number, endpoint) in input.endpoints {
        changed |= 1 << number;
        shared.write_all(place + size * (1 + usize::from(number)), &endpoint.words());
    }
    shared.write(place, if input.replaces { changed } else { 0 });
    shared.write(place + 4, changed | 1);
}

/// What [`write_input`] needs, if a context has that size.
pub const fn input_size(size: usize) -> usize {
    (1 + CONTEXTS) * size
}

/// What the controller needs to write how the device is.
pub const fn output_size(size: usize) -> usize {
    CONTEXTS * size
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::AtomicU32;

    use super::super::memory::PAGE;
    use super::*;

    #[test]
    fn a_slot_is_as_in_the_manual() {
        let slot = SlotContext { route: 0x21, speed: 3, port: 7, last: 3, ..SlotContext::default() };
        assert_eq!(slot.words(), [0x21 | 3 << 20 | 3 << 27, 7 << 16, 0, 0]);
        let hub = Some(HubTraits { ports: 4, think_time: 2 });
        assert_eq!(SlotContext { hub, ..slot }.words()[0], 0x21 | 3 << 20 | 1 << 26 | 3 << 27);
        assert_eq!(SlotContext { hub, ..slot }.words()[1..], [7 << 16 | 4 << 24, 2 << 16, 0]);
        let translator = Some((9, 2));
        assert_eq!(SlotContext { translator, ..slot }.words()[2], 9 | 2 << 8);
    }

    #[test]
    fn an_endpoint_is_as_in_the_manual() {
        let endpoint = EndpointContext {
            kind: Kind::InterruptIn,
            max_packet: 8,
            burst: 0,
            interval: 6,
            payload: 8,
            ring: 0x12_3456_7010,
        };
        assert_eq!(endpoint.words(), [6 << 16, 3 << 1 | 7 << 3 | 8 << 16, 0x3456_7011, 0x12, 8 | 8 << 16]);
        let bulk = EndpointContext {
            kind: Kind::BulkOut,
            max_packet: 1024,
            burst: 15,
            interval: 0,
            payload: 0,
            ..endpoint
        };
        assert_eq!(
            [bulk.words()[0], bulk.words()[1], bulk.words()[4]],
            [0, 6 | 2 << 3 | 15 << 8 | 1024 << 16, 3072]
        );
        let control = EndpointContext { kind: Kind::Control, max_packet: 64, ..bulk };
        assert_eq!(control.words()[4], 8);
    }

    #[test]
    fn only_what_changes_is_marked() {
        let words: Vec<_> = (0..PAGE / 4).map(|_| AtomicU32::new(!0)).collect();
        let shared = Shared::new(&words, &[0x7000]);
        let slot = SlotContext { route: 5, ..SlotContext::default() };
        let one = EndpointContext {
            kind: Kind::BulkIn,
            max_packet: 512,
            burst: 0,
            interval: 0,
            payload: 0,
            ring: 0x9000,
        };
        for size in [32, 64] {
            let endpoints = [(3, one), (4, EndpointContext { ring: 0xa000, ..one })];
            let write = |replaces| {
                write_input(&shared, 0x100, size, Input { slot: &slot, endpoints, replaces });
            };
            write(true);
            assert_eq!([shared.read(0x100), shared.read(0x104)], [0b11000, 0b11001]);
            write(false);
            assert_eq!([shared.read(0x100), shared.read(0x104)], [0, 0b11001]);
            assert_eq!(shared.read(0x100 + size), 5);
            assert_eq!(shared.read(0x100 + 4 * size + 8), 0x9001);
            assert_eq!(shared.read(0x100 + 5 * size + 8), 0xa001);
            assert_eq!(shared.read(0x100 + 3 * size + 8), 0, "nobody changes it");
            assert_eq!(shared.read(0x100 + input_size(size) - 4), 0);
        }
    }
}
