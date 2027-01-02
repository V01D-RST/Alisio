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

//! Hubs: those of USB 2.0 (its section 11.24) and those of USB 3 (USB 3.2, section 10.16), which are not that
//! different.

use super::Speed;
use super::blocks::{Command, Setup, Slot};
use super::bus::{Bus, MS};
use super::contexts::{HubTraits, Input, SlotContext};
use super::devices::Problem;
use super::ports::{MOST_PORTS, Path, Port, Seen};
use super::registers::Machine;

/// The class of those devices.
pub const CLASS: u8 = 9;

/// Kinds of requests: for the hub or for one of its ports, and which way the data goes.
const TO_HUB: u8 = 0x20;
const FROM_HUB: u8 = 0xa0;
const TO_PORT: u8 = 0x23;
const FROM_PORT: u8 = 0xa3;

const GET_STATUS: u8 = 0;
const CLEAR_FEATURE: u8 = 1;
const SET_FEATURE: u8 = 3;
const GET_DESCRIPTOR: u8 = 6;
const SET_DEPTH: u8 = 12;

/// Features of a port (USB 2.0, table 11-17; USB 3.2, table 10-9).
const ENABLE: u16 = 1;
const RESET: u16 = 4;
const POWER: u16 = 8;
const WARM_RESET: u16 = 28;

/// Bits that say what has changed in a port, and the feature that clears each one (USB 2.0, section 11.24.2.7.2;
/// USB 3.2, section 10.16.2.6.2).
const CHANGED_CONNECTION: u16 = 1 << 0;
const CHANGED_POWER: u16 = 1 << 3;
const WAS_RESET: u16 = 1 << 4;
const WAS_WARM_RESET: u16 = 1 << 5;
const CHANGES: [(u16, u16); 5] =
    [(CHANGED_CONNECTION, 16), (1 << 1, 17), (1 << 2, 18), (CHANGED_POWER, 19), (WAS_RESET, 20)];
const SUPER_CHANGES: [(u16, u16); 6] = [
    (CHANGED_CONNECTION, 16),
    (CHANGED_POWER, 19),
    (WAS_RESET, 20),
    (WAS_WARM_RESET, 29),
    (1 << 6, 25),
    (1 << 7, 26),
];

/// What a hub says about itself (USB 2.0, section 11.23.2.1; USB 3.2, section 10.15.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hub {
    traits: HubTraits,
    /// How long it takes for a port to have power, in nanoseconds.
    time_to_power: u64,
}

impl Hub {
    /// The part of it that matters.
    const LEN: u16 = 7;

    fn ask(is_super: bool) -> Setup {
        let kind = if is_super { 0x2a } else { 0x29 };
        // One of USB 3 has to be asked for all of it.
        Setup::new(FROM_HUB, GET_DESCRIPTOR, kind << 8, 0, if is_super { 12 } else { Self::LEN })
    }

    fn read(bytes: &[u8], speed: Speed) -> Option<Self> {
        let &[_, kind, ports, traits, _, time, _] = bytes.first_chunk::<{ Self::LEN as usize }>()?;
        let is_right = kind == if speed == Speed::Super { 0x2a } else { 0x29 } && ports > 0;
        // The others are not used.
        let ports = ports.min(MOST_PORTS as u8);
        // The others do not translate anything.
        let think_time = if speed == Speed::High { traits >> 5 & 3 } else { 0 };
        let traits = HubTraits { ports, think_time };
        is_right.then_some(Self { traits, time_to_power: u64::from(time) * 2 * MS })
    }
}

/// What a port says, and what has changed.
fn read_port(bytes: &[u8], is_super: bool) -> Option<(Seen, u16)> {
    let &[a, b, c, d] = bytes.first_chunk()?;
    let [status, changes] = [[a, b], [c, d]].map(u16::from_le_bytes);
    let has = |bit: u16| status & 1 << bit != 0;
    // The state of the link: USB 3.2, table 10-13.
    let is_stuck = is_super && [6, 10].contains(&(status >> 5 & 0xf));
    let speed = match (is_super, has(9), has(10)) {
        (true, ..) => Speed::Super,
        (_, true, _) => Speed::Low,
        (_, _, true) => Speed::High,
        _ => Speed::Full,
    };
    Some((Seen { is_connected: has(0), is_enabled: has(1), is_stuck, speed: speed.usual_number() }, changes))
}

impl<M: Machine> Bus<'_, M> {
    async fn order_hub(&self, slot: Slot, setup: Setup) -> Result<(), Problem> {
        self.control(slot, setup, &[], |_| ()).await
    }

    pub(super) async fn reset_in_hub(&self, slot: Slot, port: u8, is_super: bool) -> Result<(), Problem> {
        let feature = if is_super { WARM_RESET } else { RESET };
        self.order_hub(slot, Setup::new(TO_PORT, SET_FEATURE, feature, port.into(), 0)).await
    }

    /// See [`Bus::silence`].
    pub(super) async fn disable_in_hub(&self, slot: Slot, port: u8) {
        if self.speed(slot) != Some(Speed::Super) {
            // If it is not possible, the hub is not there, or it is going to start again.
            _ = self.order_hub(slot, Setup::new(TO_PORT, CLEAR_FEATURE, ENABLE, port.into(), 0)).await;
        }
    }

    /// Takes care of a hub until it is not there. `context` is what the controller knows of it, and `pipe`,
    /// its only endpoint.
    pub(super) async fn be_hub(&self, slot: Slot, context: SlotContext, pipe: usize) -> Result<(), Problem> {
        /// After as many failures in a row, it is better to start again, even if all that is behind it has to
        /// do it too.
        const MOST_FAILURES: u32 = 3;
        let (path, speed) = self.device(slot, |device| (device.path, device.speed)).ok_or(Problem::Gone)?;
        let is_super = speed == Speed::Super;
        if path.hubs() == Path::MOST_HUBS {
            return Err(Problem::TooDeep);
        }
        let read = |bytes: &[u8]| Hub::read(bytes, speed);
        let hub =
            self.control(slot, Hub::ask(is_super), &[], read).await?.ok_or(Problem::Strange("the hub"))?;
        let context = SlotContext { hub: Some(hub.traits), ..context };
        let configure = |input| Command::ConfigureEndpoints { slot, input };
        let code =
            self.command_about(configure, Input { slot: &context, endpoints: [], replaces: false }).await;
        if !code.is_right() {
            return Err(Problem::Failed(code));
        }
        if is_super {
            self.order_hub(slot, Setup::new(TO_HUB, SET_DEPTH, path.hubs().into(), 0, 0)).await?;
        }
        let ports = 1..=hub.traits.ports;
        for port in ports.clone() {
            self.order_hub(slot, Setup::new(TO_PORT, SET_FEATURE, POWER, port.into(), 0)).await?;
        }
        self.turns.rest(hub.time_to_power).await;
        for port in ports.clone() {
            self.look_at_hub_port(slot, port, is_super).await?;
        }
        self.know_device(slot);
        let mut failures = 0;
        loop {
            // A bit for each port, and the first one for the hub.
            let changed = self.read_pipe(slot, pipe, |bytes| {
                bytes.iter().take(4).rev().fold(0, |all, byte| all << 8 | u32::from(*byte))
            });
            let changed = match changed.await? {
                Ok(changed) => {
                    failures = 0;
                    changed
                }
                Err(problem) => {
                    failures += 1;
                    if failures == MOST_FAILURES {
                        return Err(problem);
                    }
                    // Nobody knows what it wanted to say, so it could be anything.
                    !0
                }
            };
            if changed & 1 != 0 {
                self.look_at_hub(slot).await?;
            }
            for port in ports.clone().filter(|port| changed & 1 << port != 0) {
                self.look_at_hub_port(slot, port, is_super).await?;
            }
        }
    }

    /// Its own power has changed. There is nothing to do, but if nobody clears it, it says so for ever.
    async fn look_at_hub(&self, slot: Slot) -> Result<(), Problem> {
        let read = |bytes: &[u8]| bytes.get(2).copied().unwrap_or(0);
        let changes = self.control(slot, Setup::new(FROM_HUB, GET_STATUS, 0, 0, 4), &[], read).await?;
        for feature in (0..2).filter(|bit| changes & 1 << bit != 0) {
            self.order_hub(slot, Setup::new(TO_HUB, CLEAR_FEATURE, feature, 0, 0)).await?;
        }
        Ok(())
    }

    /// Something has changed there, or it is the first time.
    async fn look_at_hub_port(&self, slot: Slot, port: u8, is_super: bool) -> Result<(), Problem> {
        /// If it never ends, there will be another report.
        const MOST: usize = 10;
        let all = if is_super { &SUPER_CHANGES[..] } else { &CHANGES };
        let mut changes = 0;
        let mut last = Seen::default();
        // Something could change after it says how it is and before that is cleared, so it has to say it again.
        for _ in 0..MOST {
            let ask = Setup::new(FROM_PORT, GET_STATUS, 0, port.into(), 4);
            let read = |bytes: &[u8]| read_port(bytes, is_super);
            let (seen, new) = self.control(slot, ask, &[], read).await?.ok_or(Problem::Strange("a port"))?;
            (last, changes) = (seen, changes | new);
            let mut cleared = all.iter().filter(|(bit, _)| new & bit != 0).peekable();
            if cleared.peek().is_none() {
                break;
            }
            for (_, feature) in cleared {
                self.order_hub(slot, Setup::new(TO_PORT, CLEAR_FEATURE, *feature, port.into(), 0)).await?;
            }
        }
        if changes & CHANGED_POWER != 0 {
            self.device(slot, |hub| crate::log!("{}.{port}: too much current", hub.path));
        }
        let was_reset = changes & (WAS_RESET | WAS_WARM_RESET) != 0;
        let update = |port: &mut Port| port.update(last, changes & CHANGED_CONNECTION != 0, was_reset);
        self.device(slot, |hub| update(&mut hub.ports[usize::from(port) - 1])).ok_or(Problem::Gone)
    }

    /// The hub is not there, so nothing that is behind it is. Waits until nobody uses that.
    pub(super) async fn leave_hub(&self, slot: Slot) {
        let empty = |port: &mut Port| port.update(Seen::default(), true, false);
        self.device(slot, |hub| hub.ports.iter_mut().for_each(empty));
        let is_free = || self.device(slot, |hub| !hub.ports.iter().any(Port::is_attended));
        self.turns.until(|| is_free().unwrap_or(true).then_some(())).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hub_says_how_it_is() {
        // Four ports, 16 bits of thought and 100 ms.
        let bytes = [9, 0x29, 4, 0x20, 0, 50, 100, 0, 0xff];
        let hub = Hub { traits: HubTraits { ports: 4, think_time: 1 }, time_to_power: 100 * MS };
        assert_eq!(Hub::read(&bytes, Speed::High), Some(hub));
        let think_time = |speed| Hub::read(&bytes, speed).map(|hub| hub.traits.think_time);
        assert_eq!(think_time(Speed::Full), Some(0), "it has nothing to translate");
        assert_eq!([Hub::read(&bytes, Speed::Super), Hub::read(&bytes[..6], Speed::High)], [None; 2]);
        let with = |ports| Hub::read(&[9, 0x29, ports, 0, 0, 0, 0], Speed::Full).map(|hub| hub.traits.ports);
        assert_eq!([with(0), with(15), with(200)], [None, Some(15), Some(15)]);
        let hub =
            Hub::read(&[12, 0x2a, 2, 0x60, 0, 10, 0, 0, 0, 0, 0, 0], Speed::Super).expect("it is right");
        assert_eq!((hub.traits.think_time, hub.time_to_power), (0, 20 * MS));
    }

    #[test]
    fn a_port_of_a_hub_says_what_there_is() {
        let seen = |status: u16, is_super| {
            let bytes = [status.to_le_bytes(), 0x0011u16.to_le_bytes()].concat();
            let (seen, changes) = read_port(&bytes, is_super).expect("it is long enough");
            assert_eq!(changes, CHANGED_CONNECTION | WAS_RESET);
            seen
        };
        let empty = Seen { speed: 1, ..Seen::default() };
        assert_eq!(seen(0x0100, false), empty);
        assert_eq!(seen(0x0101, false), Seen { is_connected: true, ..empty });
        assert_eq!(seen(0x0303, false), Seen { is_connected: true, is_enabled: true, speed: 2, ..empty });
        assert_eq!(seen(0x0503, false), Seen { is_connected: true, is_enabled: true, speed: 3, ..empty });
        assert_eq!(seen(0x0203, true), Seen { is_connected: true, is_enabled: true, speed: 4, ..empty });
        assert_eq!(seen(0x02c0, true), Seen { is_stuck: true, speed: 4, ..empty });
        assert_eq!(read_port(&[0; 3], false), None);
    }
}
