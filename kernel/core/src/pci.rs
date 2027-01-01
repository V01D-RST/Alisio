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

//! Devices on PCI Express: what their configuration says, and the few things that the kernel changes in
//! it (docs/adr/0014).
//!
//! The names of the registers are those of the PCI Express Base Specification. It is not public, but
//! `include/uapi/linux/pci_regs.h` in Linux has the same names and numbers, and the datasheets of the
//! chipsets of Intel describe the same registers for each of their devices.
//!
//! All of it comes from the devices and from the firmware, so nothing is trusted: a list can lead back to
//! its beginning, and a device can be gone.

mod messages;
mod power;
#[cfg(test)]
pub(crate) mod tests;
mod zones;

use alloc::vec::Vec;
use core::fmt;
use core::ops::RangeInclusive;

pub use messages::{Attention, Message, Messages, Reaction, Single, Table};
pub use power::{Left, StillActive};
pub use zones::{ZONES, Zone};

/// Of a device, or of a part of it that works as another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub segment: u16,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl Place {
    /// Of its configuration, from that of bus 0 (Enhanced Configuration Access Mechanism).
    pub fn offset(self) -> u64 {
        u64::from(self.bus) << 20 | u64::from(self.device) << 15 | u64::from(self.function) << 12
    }

    /// How what it does is signed, in its segment (requester ID).
    pub fn signature(self) -> u16 {
        u16::from(self.bus) << 8 | u16::from(self.device) << 3 | u16::from(self.function)
    }

    /// The one with that [`Self::signature`].
    pub fn signed(segment: u16, signature: u16) -> Self {
        let [bus, rest] = signature.to_be_bytes();
        Self { segment, bus, device: rest >> 3, function: rest & 0b111 }
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self { segment, bus, device, function } = self;
        if *segment != 0 {
            write!(f, "{segment:04x}:")?;
        }
        write!(f, "{bus:02x}:{device:02x}.{function}")
    }
}

/// How to reach the configuration of one function. If there is nothing there, all the bits are 1.
pub trait Config {
    /// How many bytes there are.
    const SIZE: u16 = 4096;

    /// `offset` is a multiple of 4 below [`Self::SIZE`], as in the next one.
    fn read(&self, offset: u16) -> u32;

    /// What it does must have reached the device by the next read.
    fn write(&self, offset: u16, value: u32);
}

/// What there is at a [`Place`].
#[derive(Clone, Copy, Debug)]
pub struct Function<C>(pub C);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub vendor: u16,
    pub model: u16,
    /// What it is for: its class, its subclass and how to use it, in the three lowest bytes.
    pub class: u32,
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:04x}:{:04x} {:06x}", self.vendor, self.model, self.class)
    }
}

// Offsets in the configuration.
const IDENTITY: u16 = 0x00;
/// Command, and Status in the upper half. Writing 0 there changes nothing.
const COMMAND: u16 = 0x04;
const CLASS: u16 = 0x08;
/// Header Type is its third byte.
const HEADER: u16 = 0x0c;
/// Of a bridge. The bus behind it is the second byte.
const BUSES: u16 = 0x18;
const CAPABILITIES: u16 = 0x34;

/// In the command register: which addresses it answers to, and whether it can use the RAM by itself, which
/// is also how it sends interrupts.
const COMMAND_PORTS: u32 = 1 << 0;
const COMMAND_MEMORY: u32 = 1 << 1;
pub const COMMAND_MASTER: u32 = 1 << 2;
/// It never uses the old lines for interrupts, which devices share.
const COMMAND_NO_LINE: u32 = 1 << 10;

// Identifiers of capabilities.
const POWER_MANAGEMENT: u8 = 0x01;
const MESSAGES: u8 = 0x05;
const PCI_EXPRESS: u8 = 0x10;
const MESSAGE_TABLE: u8 = 0x11;
/// Of the extended ones.
const ACCESS_CONTROL: u16 = 0x0d;

impl<C: Config> Function<C> {
    /// `None` if there is nothing, or it does not answer.
    pub fn identity(&self) -> Option<Identity> {
        const NOBODY: u16 = 0xffff;
        let id = self.0.read(IDENTITY);
        let (vendor, model) = (id as u16, (id >> 16) as u16);
        (vendor != NOBODY).then(|| Identity { vendor, model, class: self.0.read(CLASS) >> 8 })
    }

    fn header(&self) -> u8 {
        (self.0.read(HEADER) >> 16) as u8
    }

    /// Whether the same device can have other functions.
    fn has_others(&self) -> bool {
        self.header() & 0x80 != 0
    }

    /// Whether other devices are behind it. Otherwise it is one that somebody can drive.
    pub fn is_bridge(&self) -> bool {
        self.header() & 0x7f != 0
    }

    /// `None` if it is not a bridge, or of a kind that no computer of today has.
    fn leads_to(&self) -> Option<Way> {
        const BRIDGE: u8 = 1;
        const ROOT_PORT: u32 = 4;
        const TO_SWITCH: u32 = 5;
        const FROM_SWITCH: u32 = 6;
        if self.header() & 0x7f != BRIDGE {
            return None;
        }
        let bus = (self.0.read(BUSES) >> 8) as u8;
        let kind = self.find_capability(PCI_EXPRESS).map(|at| self.0.read(at) >> 20 & 0xf);
        Some(Way {
            bus,
            has_one: matches!(kind, Some(ROOT_PORT | FROM_SWITCH)),
            hides_who: !matches!(kind, Some(ROOT_PORT | TO_SWITCH | FROM_SWITCH)),
        })
    }

    /// Offset of one of the things that it says that it can do.
    fn find_capability(&self, wanted: u8) -> Option<u16> {
        const HAS_LIST: u32 = 1 << 20;
        /// They are after the header, which has 64 bytes, and in the first 256.
        const FIRST: u8 = 0x40;
        const MOST: usize = (256 - FIRST as usize) / 4;
        if self.0.read(COMMAND) & HAS_LIST == 0 {
            return None;
        }
        let mut next = self.0.read(CAPABILITIES) as u8;
        for _ in 0..MOST {
            let at = next & !3;
            if at < FIRST {
                return None;
            }
            let capability = self.0.read(at.into());
            if capability as u8 == wanted {
                return Some(at.into());
            }
            next = (capability >> 8) as u8;
        }
        None
    }

    /// Offset of one of those that only PCI Express has.
    fn find_extended_capability(&self, wanted: u16) -> Option<u16> {
        /// After the first 256 bytes.
        const FIRST: u16 = 0x100;
        let mut at = FIRST;
        for _ in 0..(C::SIZE - FIRST) / 4 {
            let capability = self.0.read(at);
            if capability as u16 == wanted {
                return Some(at);
            }
            at = (capability >> 20) as u16 & !3;
            if at < FIRST {
                break;
            }
        }
        None
    }

    /// If it is a bridge, what the devices behind it send goes up to the unit that checks it, even if it is
    /// for another of them (Access Control Services).
    pub fn keep_apart(&self) {
        // Of what it can do, and of what it does, 16 bits after: who sends each thing is who it says, and
        // requests, answers and what never went through the unit go up.
        const ALL: u32 = 1 << 0 | 1 << 2 | 1 << 3 | 1 << 4;
        if let Some(at) = self.find_extended_capability(ACCESS_CONTROL) {
            let control = self.0.read(at + 4);
            self.0.write(at + 4, control | (control & ALL) << 16);
        }
    }

    fn command(&self) -> u32 {
        self.0.read(COMMAND) & 0xffff
    }

    /// Changes some bits of the command register.
    fn set_command(&self, on: u32, off: u32) {
        self.0.write(COMMAND, self.command() & !off | on);
    }
}

/// Where a bridge leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Way {
    pub bus: u8,
    /// It is one end of a cable, so there can only be one device. Some answer as if they were all those that
    /// fit in a bus.
    has_one: bool,
    /// It can put its own name, or another, in what the devices behind it do (D51397-019, 3.12.1 and
    /// 3.12.2).
    pub hides_who: bool,
}

/// Something that [`find_all`] has found.
pub struct Found<C> {
    pub place: Place,
    pub function: Function<C>,
    pub identity: Identity,
    /// Position in the list of the bridge that leads to it.
    pub behind: Option<usize>,
    /// If it is a bridge.
    pub leads_to: Option<Way>,
}

/// All that there is in a group of buses, where the firmware left it. `config` says how to reach each
/// place, if it can.
pub fn find_all<C: Config>(
    segment: u16,
    buses: RangeInclusive<u8>,
    mut config: impl FnMut(Place) -> Option<C>,
) -> Vec<Found<C>> {
    let mut found: Vec<Found<C>> = Vec::new();
    let mut is_seen = [false; 256];
    let mut next = alloc::vec![(*buses.start(), None, false)];
    let mut index = 0;
    while let Some(&(bus, behind, is_only_one)) = next.get(index) {
        index += 1;
        if !buses.contains(&bus) || core::mem::replace(&mut is_seen[usize::from(bus)], true) {
            continue;
        }
        for device in 0..if is_only_one { 1 } else { 32 } {
            for function in 0..8 {
                let place = Place { segment, bus, device, function };
                let Some((function, identity)) = config(place).and_then(|config| {
                    let function = Function(config);
                    let identity = function.identity()?;
                    Some((function, identity))
                }) else {
                    // Without the first one there are no others, but there can be holes later.
                    if place.function == 0 { break } else { continue }
                };
                let (is_alone, leads_to) = (!function.has_others(), function.leads_to());
                next.extend(leads_to.map(|way| (way.bus, Some(found.len()), way.has_one)));
                found.push(Found { place, function, identity, behind, leads_to });
                if place.function == 0 && is_alone {
                    break;
                }
            }
        }
    }
    found
}
