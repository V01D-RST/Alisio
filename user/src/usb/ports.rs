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

//! Where something can be connected: the ports of the controller (xHCI, section 4.19) and those of the hubs.

use core::fmt;

use super::Speed;
use super::blocks::Slot;
use super::bus::{Bus, MS};
use super::devices::Problem;
use super::registers::{Machine, port as bits};

/// Those that a hub can have. One of USB 3 cannot have more, and nobody makes the others.
pub const MOST_PORTS: usize = 15;

/// What a port says that there is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Seen {
    pub is_connected: bool,
    /// What is there can be used.
    pub is_enabled: bool,
    /// Something is there, but the two sides do not understand each other, and only a warm reset changes it.
    pub is_stuck: bool,
    /// As the controller numbers it, or as [`Speed::usual_number`] does if it is a hub.
    pub speed: u8,
}

/// What is known of one.
#[derive(Clone, Copy, Debug)]
pub(super) struct Port {
    seen: Seen,
    /// How many times something has come or gone.
    changes: u32,
    /// Some task takes care of what there is.
    is_attended: bool,
    /// It has found out what it is, and it works.
    is_known: bool,
    /// Nothing worked with what there is.
    is_hopeless: bool,
    /// Since somebody asked for it.
    was_reset: bool,
}

impl Port {
    pub const EMPTY: Self = Self {
        seen: Seen { is_connected: false, is_enabled: false, is_stuck: false, speed: 0 },
        changes: 0,
        is_attended: false,
        is_known: false,
        is_hopeless: false,
        was_reset: false,
    };

    /// `has_changed` is that something has come or gone, even if there is something there now.
    pub fn update(&mut self, seen: Seen, has_changed: bool, was_reset: bool) {
        let is_same = seen.is_connected == self.seen.is_connected && seen.is_stuck == self.seen.is_stuck;
        if has_changed || !is_same {
            self.changes = self.changes.wrapping_add(1);
            self.is_known = false;
            self.is_hopeless = false;
        }
        self.was_reset |= was_reset;
        self.seen = seen;
    }

    fn has_something(&self) -> bool {
        self.seen.is_connected || self.seen.is_stuck
    }

    pub fn is_attended(&self) -> bool {
        self.is_attended
    }
}

/// Which port it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    /// The slot of the hub and which device it is, or `None` for those of the controller.
    pub hub: Option<(Slot, u32)>,
    /// From 1.
    pub port: u8,
}

/// Something that is connected to a port, until it is not there any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Link {
    pub place: Place,
    changes: u32,
}

/// Through which ports one gets to a device, for people: `3.1` is the port 1 of the hub in the port 3.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Path {
    /// That of the controller.
    pub port: u8,
    /// See [`SlotContext::route`](super::contexts::SlotContext::route).
    pub route: u32,
}

impl Path {
    /// How many hubs there can be, one behind another.
    pub const MOST_HUBS: u8 = 5;

    pub fn hubs(self) -> u8 {
        (u32::BITS - self.route.leading_zeros()).div_ceil(4) as u8
    }

    /// What is in that port of the hub that is here, or `None` if there are too many hubs.
    pub fn behind(self, port: u8) -> Option<Self> {
        let hubs = self.hubs();
        let is_possible = hubs < Self::MOST_HUBS && (1..=MOST_PORTS as u8).contains(&port);
        is_possible.then(|| Self { route: self.route | u32::from(port) << (4 * hubs), ..self })
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "port {}", self.port)?;
        (0..self.hubs()).try_for_each(|hub| write!(f, ".{}", self.route >> (4 * hub) & 0xf))
    }
}

impl<M: Machine> Bus<'_, M> {
    /// Gives them power, and looks at what there is.
    pub(super) fn start_ports(&self) {
        let ports =
            || (1..=self.capabilities.ports).filter(|port| self.capabilities.protocol(*port).is_some());
        if self.capabilities.controls_power {
            for port in ports() {
                let register = self.capabilities.port(port);
                let status = self.machine.read(register);
                self.machine.write(register, status & bits::KEPT | bits::HAS_POWER);
            }
            // Section 5.4.8.
            self.machine.rest(20 * MS);
        }
        ports().for_each(|port| self.look_at_port(port));
    }

    /// Something has changed there, or it is the first time. Until all the changes are cleared, the controller
    /// does not say anything else of that port.
    pub(super) fn look_at_port(&self, port: u8) {
        /// If it never ends, something is broken, and the others still work.
        const MOST: usize = 100;
        let Some(protocol) = self.capabilities.protocol(port).filter(|_| port <= self.capabilities.ports)
        else {
            return;
        };
        let register = self.capabilities.port(port);
        let mut status = self.machine.read(register);
        let mut changes = 0;
        for _ in 0..MOST {
            if status & bits::CHANGES == 0 {
                break;
            }
            changes |= status & bits::CHANGES;
            self.machine.write(register, status & (bits::KEPT | bits::CHANGES));
            status = self.machine.read(register);
        }
        let is_bad = [bits::INACTIVE, bits::COMPLIANCE].contains(&bits::link(status));
        let seen = Seen {
            is_connected: status & bits::IS_CONNECTED != 0,
            is_enabled: status & bits::IS_ENABLED != 0,
            is_stuck: protocol.is_super && (is_bad || status & bits::WAS_ATTACHED != 0),
            speed: bits::speed(status),
        };
        if changes & bits::POWER_CHANGE != 0 {
            crate::log!("port {port}: too much current");
        }
        let was_reset = changes & (bits::RESET_CHANGE | bits::WARM_RESET_CHANGE) != 0;
        self.with(|memory| {
            let port = &mut memory.ports[usize::from(port) - 1];
            port.update(seen, changes & bits::CONNECTION_CHANGE != 0, was_reset);
        });
    }

    /// `None` if it is of a hub that is not there any more.
    fn at<T>(&self, place: Place, job: impl FnOnce(&mut Port) -> T) -> Option<T> {
        self.with(|memory| {
            let ports = match place.hub {
                None => &mut memory.ports[..],
                Some((slot, id)) => {
                    let hub = memory.devices[usize::from(slot) - 1].as_mut().filter(|hub| hub.id == id)?;
                    &mut hub.ports[..]
                }
            };
            ports.get_mut(usize::from(place.port) - 1).map(job)
        })
    }

    pub(super) fn is_there(&self, link: Link) -> bool {
        self.at(link.place, |port| port.changes == link.changes && port.has_something()) == Some(true)
    }

    /// One with something that nobody takes care of. From now on, somebody does.
    pub(super) fn take_port(&self) -> Option<Link> {
        self.with(|memory| {
            let hubs = memory.devices.iter_mut().zip(1..).filter_map(|(device, slot)| {
                let device = device.as_mut()?;
                Some((Some((slot, device.id)), &mut device.ports[..]))
            });
            let mut all = [(None, &mut memory.ports[..])].into_iter().chain(hubs);
            all.find_map(|(hub, ports)| {
                let needs = |port: &&mut Port| port.has_something() && !port.is_attended && !port.is_hopeless;
                let (port, number) = ports.iter_mut().zip(1..=u8::MAX).find(|(port, _)| needs(port))?;
                port.is_attended = true;
                Some(Link { place: Place { hub, port: number }, changes: port.changes })
            })
        })
    }

    /// Now it is known what is there.
    pub(super) fn know(&self, link: Link) {
        self.at(link.place, |port| port.is_known = port.changes == link.changes);
    }

    /// Whether there is something of which nobody knows yet what it is, or whether it works.
    pub(super) fn is_finding_out(&self) -> bool {
        self.with(|memory| {
            let of_hubs = memory.devices.iter().flatten().flat_map(|device| &device.ports);
            let mut all = memory.ports.iter().chain(of_hubs);
            all.any(|port| port.has_something() && !port.is_known && !port.is_hopeless)
        })
    }

    /// What is there does not answer to anything any more. If not, it could answer in the place of another one
    /// that gets the same address.
    pub(super) async fn silence(&self, link: Link) {
        let Place { hub, port } = link.place;
        match hub {
            Some((slot, _)) => self.disable_in_hub(slot, port).await,
            None if self.capabilities.protocol(port).is_some_and(|protocol| !protocol.is_super) => {
                let register = self.capabilities.port(port);
                self.machine.write(register, self.machine.read(register) & bits::KEPT | bits::IS_ENABLED);
            }
            // With USB 3, each message says where it goes.
            None => (),
        }
    }

    /// The task does not take care of it any more. If there was no way to use it, nobody tries again until
    /// something else is there.
    pub(super) fn leave_port(&self, link: Link, is_hopeless: bool) {
        self.at(link.place, |port| {
            port.is_attended = false;
            port.is_known = false;
            port.is_hopeless = is_hopeless && port.changes == link.changes;
        });
    }

    /// Makes what is there answer to the address 0. Gives its speed.
    pub(super) async fn reset(&self, link: Link, is_first: bool) -> Result<Speed, Problem> {
        /// What takes the longest is to find out again how to talk to something of USB 3: this is more than what
        /// all the steps of USB 3.2, section 7.5, add up to.
        const PATIENCE: u64 = 1000 * MS;
        let Place { hub, port } = link.place;
        let is_super = match hub {
            None => self.capabilities.protocol(port).is_some_and(|protocol| protocol.is_super),
            Some((slot, _)) => self.speed(slot) == Some(Speed::Super),
        };
        // It could have gone while others had their turn.
        let seen =
            self.at(link.place, |port| port.seen).filter(|_| self.is_there(link)).ok_or(Problem::Gone)?;
        // Those of USB 3 do it by themselves when something is connected.
        if !(is_super && is_first && seen.is_enabled && !seen.is_stuck) {
            self.at(link.place, |port| port.was_reset = false);
            match hub {
                Some((slot, _)) => self.reset_in_hub(slot, port, is_super).await?,
                None => {
                    let register = self.capabilities.port(port);
                    let order = if is_super { bits::WARM_RESET } else { bits::RESET };
                    self.machine.write(register, self.machine.read(register) & bits::KEPT | order);
                }
            }
            // Even if there is another device now, that is the one that the reset leaves with the address 0.
            let is_done = || match self.at(link.place, |port| (port.was_reset, port.has_something())) {
                Some((true, _)) => Some(Ok(())),
                Some((_, true)) => None,
                _ => Some(Err(Problem::Gone)),
            };
            self.turns.until_or(self.turns.after(PATIENCE), is_done).await.ok_or(Problem::Silent)??;
            if !self.is_there(link) {
                return Err(Problem::Gone);
            }
        }
        let seen = self.at(link.place, |port| port.seen).ok_or(Problem::Gone)?;
        let speed = match hub {
            None => self.capabilities.protocol(port).and_then(|protocol| protocol.speed(seen.speed)),
            Some(_) if is_super => Some(Speed::Super),
            Some(_) => {
                [Speed::Full, Speed::Low, Speed::High].into_iter().find(|s| s.usual_number() == seen.speed)
            }
        };
        match speed {
            Some(speed) if seen.is_enabled => Ok(speed),
            _ => Err(Problem::Disabled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_says_how_to_get_there() {
        let mut path = Path { port: 3, route: 0 };
        assert_eq!((path.to_string(), path.hubs()), ("port 3".into(), 0));
        for port in [1, 15, 2, 7, 4] {
            path = path.behind(port).expect("there is room");
        }
        assert_eq!((path.to_string(), path.hubs()), ("port 3.1.15.2.7.4".into(), 5));
        assert_eq!(path.route, 0x4_72f1);
        assert_eq!(path.behind(1), None, "there are too many");
        let path = Path { port: 3, route: 0 };
        assert_eq!([path.behind(0), path.behind(16)], [None, None]);
    }

    #[test]
    fn a_port_knows_that_something_is_not_the_same() {
        let connected = Seen { is_connected: true, ..Seen::default() };
        let enabled = Seen { is_enabled: true, speed: 3, ..connected };
        let mut port = Port::EMPTY;
        let mut changes = |seen, has_changed| {
            let before = port.changes;
            port.update(seen, has_changed, false);
            port.changes != before
        };
        assert!(!changes(Seen::default(), false));
        assert!(changes(connected, true));
        assert!(!changes(enabled, false), "it is the same, and now it works");
        assert!(changes(enabled, true), "it has gone and come back");
        assert!(changes(Seen { is_stuck: true, ..enabled }, false));
        assert!(changes(enabled, false));
        assert!(changes(Seen::default(), false));
    }
}
