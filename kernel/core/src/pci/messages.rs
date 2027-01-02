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

//! Interrupts that a device sends as a message: it writes a number at an address, and that reaches a CPU.

use core::ops::Range;

use alisio_abi::boot::PAGE_SIZE;

use super::{Config, Function, MESSAGE_TABLE, MESSAGES, ZONES, Zone};

/// What the device has to write, and where.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub address: u32,
    pub data: u32,
}

impl Message {
    /// Interrupts the CPU with that identifier, once each time (Intel SDM vol. 3A, 13.11).
    pub fn to(apic_id: u8, vector: u8) -> Self {
        const ADDRESSES: u32 = 0xfee0_0000;
        // The rest of the bits are 0: to that CPU and no other, a normal interrupt, for each message.
        Self { address: ADDRESSES | u32::from(apic_id) << 12, data: vector.into() }
    }

    /// What an interrupt controller for devices needs to send this when the line of one of its inputs
    /// changes (Intel VT-d, D51397-019, figure 5-3, and Intel 334659, vol. 2, chapter 27). It is the same
    /// with an IOMMU and without it.
    pub fn from_line(self, is_active_low: bool) -> u64 {
        const ACTIVE_LOW: u64 = 1 << 13;
        let (address, data) = (u64::from(self.address), u64::from(self.data));
        // The address has, from bit 4, what here is from bit 48, and one more in bit 2.
        let destination = (address >> 4 & 0xffff) << 48 | (address >> 2 & 1) << 11;
        destination | if is_active_low { ACTIVE_LOW } else { 0 } | data & 0x7ff
    }
}

/// How a device sends them. The offsets are those of what says so in its configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Messages {
    /// MSI-X.
    Table(Table),
    /// MSI. The device can have several, but they would have to be in a row, so this only uses one.
    Single(Single),
}

/// A table in the registers of the device, with a message in each entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Table {
    at: u16,
    pub count: u16,
    /// Which zone it is in, and from where.
    pub zone: usize,
    pub offset: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Single {
    at: u16,
    pub(super) is_wide: bool,
    pub(super) can_silence: bool,
}

impl<C: Config> Function<C> {
    /// `None` if it cannot. `zones` are those that it has.
    pub fn messages(&self, zones: &[Option<Zone>; ZONES]) -> Option<Messages> {
        let is_within = |table: &Table| {
            let zone = zones.get(table.zone).copied().flatten();
            zone.is_some_and(|zone| table.range().end <= zone.size)
        };
        let table = self.find_table().filter(is_within).map(Messages::Table);
        table.or_else(|| self.find_single().map(Messages::Single))
    }

    pub(super) fn find_table(&self) -> Option<Table> {
        const ZONE: u32 = 0b111;
        let at = self.find_capability(MESSAGE_TABLE)?;
        let place = self.0.read(at + 4);
        Some(Table {
            at,
            count: (self.0.read(at) >> 16 & 0x7ff) as u16 + 1,
            zone: (place & ZONE) as usize,
            offset: (place & !ZONE).into(),
        })
    }

    pub(super) fn find_single(&self) -> Option<Single> {
        const IS_WIDE: u32 = 1 << 23;
        const CAN_SILENCE: u32 = 1 << 24;
        let at = self.find_capability(MESSAGES)?;
        let control = self.0.read(at);
        Some(Single { at, is_wide: control & IS_WIDE != 0, can_silence: control & CAN_SILENCE != 0 })
    }

    /// Neither of the two ways, until somebody turns one on.
    pub(super) fn turn_messages_off(&self) {
        if let Some(table) = self.find_table() {
            table.set(self, false);
        }
        if let Some(single) = self.find_single() {
            single.set(self, false);
        }
    }
}

impl Table {
    /// Of an entry: the address, the number, and whether it is silent.
    pub const ENTRY: usize = 16;
    /// The value of the last word of an entry that is silent. Meanwhile, the device remembers that it had
    /// something to say.
    pub const SILENT: u32 = 1;

    /// Where it is in its zone.
    pub fn range(&self) -> Range<u64> {
        self.offset..self.offset + u64::from(self.count) * Self::ENTRY as u64
    }

    /// Its address, in the zone where it is.
    fn place(&self, zone: &Zone) -> Range<u64> {
        let Range { start, end } = self.range();
        zone.address + start..zone.address + end
    }

    /// All the pages where some of it is.
    pub fn pages(&self, zone: &Zone) -> Range<u64> {
        let Range { start, end } = self.place(zone);
        start / PAGE_SIZE * PAGE_SIZE..end.next_multiple_of(PAGE_SIZE)
    }

    /// The addresses that its driver cannot have. If somebody checks which device sends each interrupt, a
    /// page that also has other registers does no harm.
    pub fn hidden(&self, zone: &Zone, are_checked: bool) -> Range<u64> {
        let Range { start, end } = self.place(zone);
        if !are_checked {
            return start..end;
        }
        let (start, end) = (start.next_multiple_of(PAGE_SIZE), end / PAGE_SIZE * PAGE_SIZE);
        start..end.max(start)
    }

    /// Whether the device uses it. All its entries should be right before that.
    pub fn set<C: Config>(&self, function: &Function<C>, is_on: bool) {
        const ON: u32 = 1 << 31;
        const ALL_SILENT: u32 = 1 << 30;
        let control = function.0.read(self.at) & !(ON | ALL_SILENT);
        function.0.write(self.at, if is_on { control | ON } else { control });
    }
}

impl Single {
    const ON: u32 = 1 << 16;
    /// How many of those that it can have it uses, as a power of 2.
    const COUNT: u32 = 0b111 << 20;

    fn set<C: Config>(&self, function: &Function<C>, is_on: bool) {
        let control = function.0.read(self.at) & !(Self::ON | Self::COUNT);
        function.0.write(self.at, if is_on { control | Self::ON } else { control });
    }

    /// The device can send this from here on.
    pub fn start<C: Config>(&self, function: &Function<C>, message: Message) {
        self.set(function, false);
        function.0.write(self.at + 4, message.address);
        if self.is_wide {
            function.0.write(self.at + 8, 0);
        }
        function.0.write(self.at + if self.is_wide { 12 } else { 8 }, message.data);
        self.silence(function, false);
        self.set(function, true);
    }

    /// Without a way to do only that, it cannot send anything, and it does not remember that it wanted to.
    pub fn silence<C: Config>(&self, function: &Function<C>, is_silent: bool) {
        if self.can_silence {
            function.0.write(self.at + if self.is_wide { 16 } else { 12 }, is_silent.into());
        } else {
            self.set(function, !is_silent);
        }
        // The answer comes after what it had already sent.
        function.0.read(self.at);
    }
}

/// How a driver is doing with one of its interrupts. A device that never stops asking for attention must
/// not leave the others without CPU, so it is only heard again when its driver waits for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Attention {
    /// It has seen all that there was.
    #[default]
    Ready,
    /// It knows that there was something, and has not waited again.
    Told,
    /// Besides, there was something else, and nothing more will come.
    Silenced,
}

/// What to do with an interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reaction {
    /// The driver has to know.
    Tell,
    Silence,
    /// It was already on its way.
    Ignore,
}

impl Attention {
    pub fn on_interrupt(&mut self) -> Reaction {
        let (next, reaction) = match self {
            Self::Ready => (Self::Told, Reaction::Tell),
            Self::Told => (Self::Silenced, Reaction::Silence),
            Self::Silenced => (Self::Silenced, Reaction::Ignore),
        };
        *self = next;
        reaction
    }

    /// The driver is going to wait. Returns whether it was silenced: then it has to be heard again, and the
    /// driver has to look once more, because something may have been lost.
    #[must_use]
    pub fn on_wait(&mut self) -> bool {
        core::mem::take(self) == Self::Silenced
    }
}
