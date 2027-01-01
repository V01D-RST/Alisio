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

//! The commands of a USB disk.
//!
//! What is written can stay for some time in a memory of the disk that needs power. Only what was written before a
//! [`Disk::sync`] that has worked is there for sure. If it has not worked, or a write has not, nobody knows what
//! there is in anything that was written after the last one that did.

use core::fmt;

use super::bulk_only::{BulkOnly, Outcome, SENSE, SMALL, WHOLE, Wire};
use super::{Place, SECTOR, Way};
use crate::usb::door::{Failure, Fault};

/// Why the disk has not done something, in its own words (SCSI, section 2.4.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sense {
    /// It is about something that the disk had already said that was right.
    pub is_late: bool,
    /// In general.
    pub key: u8,
    /// In detail.
    pub code: u8,
    pub more: u8,
}

impl Sense {
    const LEN: usize = 18;

    /// Table 27. Without its codes, it could be anything.
    fn read(bytes: &[u8]) -> Option<Self> {
        let is_late = match bytes.first()? & 0x7f {
            0x70 => false,
            0x71 => true,
            _ => return None,
        };
        Some(Self { is_late, key: bytes.get(2)? & 0xf, code: *bytes.get(12)?, more: *bytes.get(13)? })
    }
}

impl fmt::Display for Sense {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:x}/{:02x}/{:02x}", self.key, self.code, self.more)
    }
}

/// Why a disk is of no use, or something has not been done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The disk is not there any more, or it does not answer as it should.
    Wire(Failure),
    /// What it says.
    Disk(Sense),
    /// It says that all is right, but there is less than what it was asked for.
    Short,
    /// It is something else, with that number.
    OtherKind(u8),
    /// It is a reader of cards, and there is none.
    Empty,
    /// Its sectors have another size.
    OtherSectors(u32),
    /// It has 2 TiB or more.
    TooLarge,
    /// Nobody can write there.
    Protected,
    /// What there is now could be another one, so it is not for those that used the first one.
    Changed,
    /// The disk has not kept something that it had accepted.
    Lost,
    /// It has no such sectors.
    Outside,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Wire(Failure::Gone) => write!(f, "it is not there any more"),
            Self::Wire(failure) => write!(f, "it does not answer as it should: {failure:?}"),
            Self::Disk(sense) => write!(f, "it says {sense}"),
            Self::Short => write!(f, "it does less than what it says"),
            Self::OtherKind(kind) => write!(f, "it is not a disk, but something of kind {kind}"),
            Self::Empty => write!(f, "there is nothing in it"),
            Self::OtherSectors(size) => write!(f, "its sectors have {size} bytes, not {SECTOR}"),
            Self::TooLarge => write!(f, "it has 2 TiB or more"),
            Self::Protected => write!(f, "it is protected against writing"),
            Self::Changed => write!(f, "what was in it could be another one now"),
            Self::Lost => write!(f, "it has not kept what it had accepted"),
            Self::Outside => write!(f, "it has no such sectors"),
        }
    }
}

/// What to do after something that has failed.
enum Next {
    Fail(Problem),
    /// It has told something else that it had to tell. The command is still to be done.
    AskAgain,
    WaitForIt(Problem),
    TryAgain(Problem),
}

pub struct Disk<W> {
    bus: BulkOnly<W>,
    count: u32,
    /// Something was written after the last time that all was safe.
    has_unsafe: bool,
    /// Something of that may be lost.
    has_lost: bool,
    has_cache: bool,
    has_changed: bool,
    is_started: bool,
}

impl<W: Wire> Disk<W> {
    /// Looks at what it is, and waits until it can be used.
    pub fn start(wire: W) -> Result<Self, Problem> {
        const INQUIRY: u8 = 0x12;
        const READ_CAPACITY: u8 = 0x25;
        const INQUIRY_LEN: usize = 36;
        const CAPACITY_LEN: usize = 8;
        let mut disk = Self {
            bus: BulkOnly::new(wire),
            count: 0,
            has_unsafe: false,
            has_lost: false,
            has_cache: true,
            has_changed: false,
            is_started: false,
        };
        // Section 3.6.
        let mut answer = [0; INQUIRY_LEN];
        disk.ask(&[INQUIRY, 0, 0, 0, INQUIRY_LEN as u8, 0], &mut answer)?;
        if answer[0] != 0 {
            return Err(Problem::OtherKind(answer[0]));
        }
        // Section 3.53: TEST UNIT READY.
        disk.run(&[0; 6], None)?;
        // Section 3.22.
        let mut answer = [0; CAPACITY_LEN];
        disk.ask(&[READ_CAPACITY, 0, 0, 0, 0, 0, 0, 0, 0, 0], &mut answer)?;
        let [a, b, c, d, e, f, g, h] = answer;
        let [last, size] = [[a, b, c, d], [e, f, g, h]].map(u32::from_be_bytes);
        if size != SECTOR as u32 {
            return Err(Problem::OtherSectors(size));
        }
        // All its bits are 1 if the number does not fit there.
        disk.count = last.checked_add(1).ok_or(Problem::TooLarge)?;
        disk.is_started = true;
        Ok(disk)
    }

    pub fn wire(&self) -> &W {
        &self.bus.wire
    }

    /// How many sectors it has.
    pub fn count(&self) -> u64 {
        self.count.into()
    }

    /// Reads from that sector, as many as there is place for.
    pub fn read(&mut self, first: u64, place: Place) -> Result<(), Problem> {
        const READ: u8 = 0x28;
        let command = self.to_move(READ, first, place)?;
        self.run(&command, Some((Way::In, place)))
    }

    /// Whoever wants to be sure that it is there has to call [`Self::sync`].
    pub fn write(&mut self, first: u64, place: Place) -> Result<(), Problem> {
        const WRITE: u8 = 0x2a;
        let command = self.to_move(WRITE, first, place)?;
        let result = self.run(&command, Some((Way::Out, place)));
        // Even if it has failed, a part could be done.
        self.has_unsafe = true;
        result
    }

    /// Sections 3.16 and 3.60: they are the same but for the first byte.
    fn to_move(&self, kind: u8, first: u64, place: Place) -> Result<[u8; 10], Problem> {
        let count = place.len / SECTOR as u32;
        let is_right = count > 0 && place.len.is_multiple_of(SECTOR as u32);
        let end = first.checked_add(count.into()).filter(|end| is_right && *end <= self.count());
        let (Some(_), Ok(count)) = (end, u16::try_from(count)) else { return Err(Problem::Outside) };
        let [a, b, c, d] = (first as u32).to_be_bytes();
        let [high, low] = count.to_be_bytes();
        Ok([kind, 0, a, b, c, d, 0, high, low, 0])
    }

    /// Whatever was written before this is there for ever, if this says so.
    pub fn sync(&mut self) -> Result<(), Problem> {
        const SYNCHRONIZE_CACHE: u8 = 0x35;
        const ILLEGAL_REQUEST: u8 = 5;
        const UNKNOWN_COMMAND: u8 = 0x20;
        const UNKNOWN_FIELD: u8 = 0x24;
        if self.has_cache {
            // Section 3.51: all of it, and until it is done.
            match self.run(&[SYNCHRONIZE_CACHE, 0, 0, 0, 0, 0, 0, 0, 0, 0], None) {
                // Those that have no such memory do not have to know this.
                Err(Problem::Disk(Sense {
                    key: ILLEGAL_REQUEST,
                    code: UNKNOWN_COMMAND | UNKNOWN_FIELD,
                    is_late: false,
                    ..
                })) => self.has_cache = false,
                result => result?,
            }
        }
        self.has_unsafe = false;
        if core::mem::take(&mut self.has_lost) { Err(Problem::Lost) } else { Ok(()) }
    }

    /// Reads one for the driver itself.
    pub fn look(&mut self, sector: u64) -> Result<[u8; SECTOR], Problem> {
        self.read(sector, self.bus.place(WHOLE, SECTOR))?;
        let mut bytes = [0; SECTOR];
        self.bus.wire.own().read_bytes(WHOLE, &mut bytes);
        Ok(bytes)
    }

    /// The same as [`Self::run`], with an answer that is short but has to be complete.
    fn ask(&mut self, command: &[u8], answer: &mut [u8]) -> Result<(), Problem> {
        self.run(command, Some((Way::In, self.bus.place(SMALL, answer.len()))))?;
        self.bus.wire.own().read_bytes(SMALL, answer);
        Ok(())
    }

    /// Has it done. All the commands of this can be repeated without any harm.
    fn run(&mut self, command: &[u8], data: Option<(Way, Place)>) -> Result<(), Problem> {
        /// How many times something can fail, and how much else the disk can have to tell before that.
        const TRIES: u32 = 3;
        const MOST_NEWS: u32 = 10;
        /// A disk that turns needs some seconds to start.
        const PATIENCE: u64 = 30_000_000_000;
        const PAUSE: u64 = 100_000_000;
        if self.has_changed {
            return Err(Problem::Changed);
        }
        let limit = self.bus.wire.now().saturating_add(PATIENCE);
        let (mut failures, mut news) = (0, 0);
        loop {
            let next = match self.bus.run(command, data) {
                Ok(outcome) => {
                    let has_all = data.is_none_or(|(_, place)| outcome.moved == place.len as usize);
                    match outcome.has_passed {
                        true if has_all => return Ok(()),
                        true => Next::TryAgain(Problem::Short),
                        false => {
                            let sense = self.sense()?;
                            match self.understand(sense, has_all) {
                                Some(next) => next,
                                None => return Ok(()),
                            }
                        }
                    }
                }
                Err(failure @ Failure::Device(_)) => Next::TryAgain(Problem::Wire(failure)),
                Err(failure) => Next::Fail(Problem::Wire(failure)),
            };
            match next {
                Next::AskAgain if news < MOST_NEWS => news += 1,
                Next::WaitForIt(_) if self.bus.wire.now() < limit => self.bus.wire.rest(PAUSE),
                Next::TryAgain(_) if failures + 1 < TRIES => failures += 1,
                Next::AskAgain => return Err(Problem::Wire(Failure::Device(Fault::Broken))),
                Next::Fail(problem) | Next::WaitForIt(problem) | Next::TryAgain(problem) => {
                    return Err(problem);
                }
            }
        }
    }

    /// What to do after a command that has failed because of that, or `None` if it has worked. Tables 28 and 29.
    fn understand(&mut self, sense: Sense, has_all: bool) -> Option<Next> {
        const RECOVERED_ERROR: u8 = 1;
        const NOT_READY: u8 = 2;
        const ILLEGAL_REQUEST: u8 = 5;
        const UNIT_ATTENTION: u8 = 6;
        const DATA_PROTECT: u8 = 7;
        // These two are not in table 29, but in the list of T10: www.t10.org/lists/asc-num.txt.
        const NO_MEDIUM: u8 = 0x3a;
        const MEDIUM_MAY_HAVE_CHANGED: u8 = 0x28;
        const HAS_STARTED: u8 = 0x29;
        if sense.is_late {
            // Whatever it is, it is about something that was already written (section 2.4.1.4).
            self.has_lost = true;
            return Some(Next::AskAgain);
        }
        Some(match (sense.key, sense.code) {
            (RECOVERED_ERROR, _) if has_all => return None,
            (NOT_READY, NO_MEDIUM) | (UNIT_ATTENTION, MEDIUM_MAY_HAVE_CHANGED) if self.is_started => {
                self.has_changed = true;
                Next::Fail(Problem::Changed)
            }
            (NOT_READY, NO_MEDIUM) => Next::Fail(Problem::Empty),
            (NOT_READY, _) => Next::WaitForIt(Problem::Disk(sense)),
            (UNIT_ATTENTION, code) => {
                self.has_lost |= code == HAS_STARTED && self.has_unsafe;
                Next::AskAgain
            }
            (DATA_PROTECT, _) => Next::Fail(Problem::Protected),
            (ILLEGAL_REQUEST, _) => Next::Fail(Problem::Disk(sense)),
            _ => Next::TryAgain(Problem::Disk(sense)),
        })
    }

    /// Asks the disk why the last command has failed (section 3.37).
    fn sense(&mut self) -> Result<Sense, Problem> {
        const REQUEST_SENSE: u8 = 3;
        const NOTHING: u8 = 0;
        const TRIES: usize = 3;
        let command = [REQUEST_SENSE, 0, 0, 0, Sense::LEN as u8, 0];
        let data = (Way::In, self.bus.place(SENSE, Sense::LEN));
        for index in 0..TRIES {
            match self.bus.run(&command, Some(data)) {
                Ok(Outcome { has_passed: true, moved }) => {
                    let mut bytes = [0; Sense::LEN];
                    self.bus.wire.own().read_bytes(SENSE, &mut bytes);
                    match Sense::read(&bytes[..moved]) {
                        // It has already said it, and it does not say it twice.
                        Some(Sense { key: NOTHING, .. }) if index > 0 => break,
                        Some(sense) => return Ok(sense),
                        None => (),
                    }
                }
                // Now it only knows why this one has.
                Ok(_) => break,
                Err(Failure::Device(_)) => (),
                Err(failure) => return Err(Problem::Wire(failure)),
            }
        }
        if !self.is_started {
            return Err(Problem::Wire(Failure::Device(Fault::Broken)));
        }
        // Maybe it was that there is another medium there.
        self.has_changed = true;
        Err(Problem::Changed)
    }
}
