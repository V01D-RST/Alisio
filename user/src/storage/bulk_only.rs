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

//! How a command gets to a USB disk, and its result comes back.
//!
//! There are three steps, always one after the other: a block of 31 bytes with the command, its data if there is
//! any, and a block of 13 bytes that says how it was (BOT, section 5).

use super::{Place, Way};
use crate::usb::door::{Failure, Fault};
use crate::usb::memory::{PAGE, Shared};

/// How the data moves.
pub trait Wire {
    /// Moves that, and gives how much has moved. After an error, both sides are ready for something else: if the
    /// device had stalled, it does not any more.
    fn transfer(&self, way: Way, place: Place) -> Result<usize, Failure>;

    /// Tells the device to forget the command that it has, and then both endpoints start from nothing.
    fn reset(&self) -> Result<(), Failure>;

    /// Memory that only this driver and the device use, of [`OWN_PAGES`].
    fn own(&self) -> Shared<'_>;

    /// The number of its loan.
    fn own_loan(&self) -> u8;

    /// The clock, in nanoseconds.
    fn now(&self) -> u64;

    fn rest(&self, nanoseconds: u64);
}

impl<W: Wire> Wire for &W {
    fn transfer(&self, way: Way, place: Place) -> Result<usize, Failure> {
        (**self).transfer(way, place)
    }

    fn reset(&self) -> Result<(), Failure> {
        (**self).reset()
    }

    fn own(&self) -> Shared<'_> {
        (**self).own()
    }

    fn own_loan(&self) -> u8 {
        (**self).own_loan()
    }

    fn now(&self) -> u64 {
        (**self).now()
    }

    fn rest(&self, nanoseconds: u64) {
        (**self).rest(nanoseconds);
    }
}

pub const OWN_PAGES: usize = 1;
// What is in that memory, by where it starts.
const COMMAND: usize = 0;
const STATUS: usize = 64;
/// For why a command has failed, which can come after its data.
pub const SENSE: usize = 96;
/// For answers that are shorter than a sector.
pub const SMALL: usize = 128;
/// For one sector.
pub const WHOLE: usize = 512;

const COMMAND_LEN: usize = 31;
const STATUS_LEN: usize = 13;
/// The longest command (BOT, section 5.1).
const MOST_IN_COMMAND: usize = 16;

/// What the device says about a command that it has understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub has_passed: bool,
    /// How much of the data is of use, in bytes.
    pub moved: usize,
}

/// A device, which does one thing at a time (BOT, section 3.4).
pub struct BulkOnly<W> {
    pub wire: W,
    /// So that the result of a command is not taken for that of another one.
    tag: u32,
}

impl<W: Wire> BulkOnly<W> {
    pub fn new(wire: W) -> Self {
        Self { wire, tag: 0 }
    }

    /// Where that is, in the memory of the driver.
    pub fn place(&self, start: usize, len: usize) -> Place {
        assert!(start + len <= OWN_PAGES * PAGE, "it is not there");
        Place { loan: self.wire.own_loan(), offset: start as u32, len: len as u32 }
    }

    /// Asks the device to do that, and waits until it has done it. With [`Failure::Device`], nobody knows whether
    /// it has, but it can be asked again.
    pub fn run(&mut self, command: &[u8], data: Option<(Way, Place)>) -> Result<Outcome, Failure> {
        let result = self.try_to_run(command, data);
        if let Err(Failure::Device(_)) = result {
            // Each side could be waiting for something else (BOT, section 5.3.4).
            self.wire.reset()?;
        }
        result
    }

    fn try_to_run(&mut self, command: &[u8], data: Option<(Way, Place)>) -> Result<Outcome, Failure> {
        const IN: u8 = 1 << 7;
        self.tag = self.tag.wrapping_add(1);
        let len = data.map_or(0, |(_, place)| place.len);
        // Table 5.1. It is always for the first unit, with number 0.
        let mut block = [0; COMMAND_LEN];
        assert!((1..=MOST_IN_COMMAND).contains(&command.len()), "it is not a command");
        block[..4].copy_from_slice(b"USBC");
        block[4..8].copy_from_slice(&self.tag.to_le_bytes());
        block[8..12].copy_from_slice(&len.to_le_bytes());
        block[12] = if data.is_some_and(|(way, _)| way == Way::In) { IN } else { 0 };
        block[14] = command.len() as u8;
        block[15..15 + command.len()].copy_from_slice(command);
        self.wire.own().write_bytes(COMMAND, &block);
        if self.wire.transfer(Way::Out, self.place(COMMAND, COMMAND_LEN))? != COMMAND_LEN {
            return Err(Failure::Device(Fault::Broken));
        }
        let moved = match data.map(|(way, place)| self.wire.transfer(way, place)) {
            None => 0,
            Some(Ok(moved)) => moved,
            // It has stopped before the end, and now it says why (section 5.3.2). Nobody knows how much has moved.
            Some(Err(Failure::Device(Fault::Unable))) => 0,
            Some(Err(failure)) => return Err(failure),
        };
        let (has_passed, left) = self.read_status(len)?;
        Ok(Outcome { has_passed, moved: moved.min((len - left) as usize) })
    }

    /// Gives whether the last command has passed, and how much of its data does not count (table 5.2).
    fn read_status(&self, len: u32) -> Result<(bool, u32), Failure> {
        let place = self.place(STATUS, STATUS_LEN);
        let moved = match self.wire.transfer(Way::In, place) {
            // The device could have stalled because of the data. Only the second time it is a failure (figure 2).
            Err(Failure::Device(Fault::Unable | Fault::Broken)) => self.wire.transfer(Way::In, place),
            result => result,
        }?;
        let mut block = [0; STATUS_LEN];
        self.wire.own().read_bytes(STATUS, &mut block);
        let word = |at: usize| u32::from_le_bytes([block[at], block[at + 1], block[at + 2], block[at + 3]]);
        let is_valid = moved == STATUS_LEN && block.starts_with(b"USBS") && word(4) == self.tag;
        let left = word(8);
        // Section 6.3. The other numbers mean that the device is lost, or nothing.
        match block[12] {
            status @ (0 | 1) if is_valid && left <= len => Ok((status == 0, left)),
            _ => Err(Failure::Device(Fault::Broken)),
        }
    }
}
