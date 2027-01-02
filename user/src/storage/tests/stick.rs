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

//! A simulated USB disk. It wants the driver to do exactly what the norms say, and fails if it does not. What
//! can go wrong in a real one, it does when it is told to.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::AtomicU32;

use crate::storage::bulk_only::{OWN_PAGES, Wire};
use crate::storage::{Place, SECTOR, Way};
use crate::usb::door::{Failure, Fault};
use crate::usb::memory::{PAGE, Shared};

pub const OWN_LOAN: u8 = 7;
pub const CLIENT_LOAN: u8 = 3;
pub const CLIENT_PAGES: usize = 16;

pub type Sector = [u8; SECTOR];

/// Something that goes wrong with a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// It stalls instead of taking the command.
    RefusesCommand,
    /// It says why with these, and does nothing.
    Says(u8, u8, u8),
    /// The same after a half of the data. If it is a write, that half is done.
    SaysAfterHalf(u8, u8, u8),
    /// It has done it, with some effort.
    Recovered,
    /// It says that something of before has failed, and a part of what was not safe is not there any more.
    LosesSomething,
    /// It has had no power for a moment, so whatever was not safe is lost.
    Restarts,
    /// Somebody has put another medium in its place.
    IsChanged,
    IsTakenOut,
    /// Only a half of the data comes, and it says so, or it does not.
    Half,
    HalfAndLies,
    /// Only a half of the data is right, and it says so, but all of it moves (BOT, sections 6.7.2 and 6.7.3).
    HalfAndPads,
    /// The status is like this. The rest is as it should.
    StallsAtStatus(u8),
    OtherTag,
    OtherSignature,
    ShortStatus,
    PhaseError,
    StrangeStatus,
    TooMuchLeft,
    /// It does not answer any more, in that step, until it is reset.
    SilentAtCommand,
    SilentAtData,
    SilentAtStatus,
    /// The same, but it had done all.
    SilentAtStatusOnceDone,
    /// Nobody understands a packet.
    NoiseAtData,
    NoiseAtStatus,
    /// It never answers again.
    Dies,
    IsUnplugged,
}

impl Wrong {
    /// Those after which it still can be used, and nothing is lost.
    pub const HARMLESS: [Self; 27] = [
        Self::RefusesCommand,
        Self::Says(6, 0x29, 0),
        Self::Says(6, 0x2a, 1),
        Self::Says(6, 0x3f, 0xe),
        Self::Says(2, 4, 1),
        Self::Says(0, 0, 0),
        Self::Says(0xb, 0x47, 0),
        Self::SaysAfterHalf(3, 0x11, 0),
        Self::SaysAfterHalf(4, 0x44, 0),
        Self::SaysAfterHalf(1, 0x17, 1),
        Self::Recovered,
        Self::Half,
        Self::HalfAndPads,
        Self::StallsAtStatus(1),
        Self::StallsAtStatus(2),
        Self::OtherTag,
        Self::OtherSignature,
        Self::ShortStatus,
        Self::PhaseError,
        Self::StrangeStatus,
        Self::TooMuchLeft,
        Self::SilentAtCommand,
        Self::SilentAtData,
        Self::SilentAtStatus,
        Self::SilentAtStatusOnceDone,
        Self::NoiseAtData,
        Self::NoiseAtStatus,
    ];
}

/// What it waits for.
#[derive(Clone, Debug)]
enum Step {
    Command,
    /// It has this for the driver, and stalls after it if it is less than what the driver wants.
    Gives(Vec<u8>, usize, Status),
    /// It wants that many bytes, for the sectors from that one, and only keeps some.
    Takes(usize, u32, usize, Status),
    Status(Status),
    /// It does nothing until it is reset. Every endpoint stalls, or none says anything.
    Stuck(Fault),
}

#[derive(Clone, Copy, Debug)]
struct Status {
    result: u8,
    left: u32,
    /// How many times it has to stall before.
    stalls: u8,
    wrong: Option<Wrong>,
}

pub struct State {
    pub kind: u8,
    pub last_sector: u32,
    pub sector_size: u32,
    pub is_protected: bool,
    pub knows_sync: bool,
    /// What it says before anything else.
    pub news: VecDeque<(u8, u8, u8)>,
    /// How long it takes to be ready.
    pub ready_at: u64,
    pub medium: Vec<Sector>,
    /// What is not in the medium yet.
    pub cache: BTreeMap<u32, Sector>,
    /// What goes wrong, starting with the next command that is one of those that count.
    pub wrongs: VecDeque<Option<Wrong>>,
    /// Which commands count: all but REQUEST SENSE, or only that one.
    pub is_for_sense: bool,
    pub commands: Vec<u8>,
    pub resets: usize,
    step: Step,
    sense: Option<(u8, u8, u8, u8)>,
    tag: u32,
    is_dead: bool,
    is_gone: bool,
}

pub struct Stick {
    own: Vec<AtomicU32>,
    client: Vec<AtomicU32>,
    pub state: RefCell<State>,
    pub time: Cell<u64>,
}

const ADDRESSES: [u64; CLIENT_PAGES] = [0; _];

fn pages(count: usize) -> Vec<AtomicU32> {
    (0..count * PAGE / 4).map(|_| AtomicU32::new(0xdddd_dddd)).collect()
}

impl Stick {
    /// Each sector has its own data.
    pub fn new(count: u32) -> Self {
        let medium = (0..count).map(|sector| sector_with(u64::from(sector) + 1)).collect();
        let state = State {
            kind: 0,
            last_sector: count.wrapping_sub(1),
            sector_size: SECTOR as u32,
            is_protected: false,
            knows_sync: true,
            news: VecDeque::new(),
            ready_at: 0,
            medium,
            cache: BTreeMap::new(),
            wrongs: VecDeque::new(),
            is_for_sense: false,
            commands: Vec::new(),
            resets: 0,
            step: Step::Command,
            sense: None,
            tag: 0,
            is_dead: false,
            is_gone: false,
        };
        let (own, client) = (pages(OWN_PAGES), pages(CLIENT_PAGES));
        Self { own, client, state: RefCell::new(state), time: Cell::new(0) }
    }

    /// The memory of the client.
    pub fn client(&self) -> Shared<'_> {
        Shared::new(&self.client, &ADDRESSES)
    }

    fn memory(&self, place: Place) -> (Shared<'_>, usize, usize) {
        let (offset, len) = (place.offset as usize, place.len as usize);
        let (memory, size) = match place.loan {
            OWN_LOAN => (self.own(), OWN_PAGES * PAGE),
            CLIENT_LOAN => (self.client(), CLIENT_PAGES * PAGE),
            other => panic!("nobody has lent {other}"),
        };
        assert!(len > 0 && offset + len <= size, "it is outside of what is lent");
        (memory, offset, len)
    }
}

pub fn sector_with(value: u64) -> Sector {
    let mut sector = [0; SECTOR];
    sector.as_chunks_mut().0.iter_mut().for_each(|part| *part = value.to_le_bytes());
    sector
}

pub fn value_of(sector: &Sector) -> u64 {
    let value = u64::from_le_bytes(sector[..8].try_into().unwrap());
    assert_eq!(*sector, sector_with(value), "it is made of several ones");
    value
}

impl Wire for Stick {
    fn transfer(&self, way: Way, place: Place) -> Result<usize, Failure> {
        let (memory, offset, len) = self.memory(place);
        self.time.set(self.time.get() + 1_000_000);
        let state = &mut *self.state.borrow_mut();
        if state.is_gone {
            return Err(Failure::Gone);
        }
        if state.is_dead {
            return Err(Failure::Device(Fault::Silent));
        }
        match way {
            Way::Out => {
                let mut bytes = vec![0; len];
                memory.read_bytes(offset, &mut bytes);
                state.take(&bytes, self.time.get()).map(|()| len).map_err(Failure::Device)
            }
            Way::In => {
                let given = state.give(len).map_err(Failure::Device)?;
                // Only what comes changes.
                let mut bytes = vec![0; len.next_multiple_of(4)];
                memory.read_bytes(offset, &mut bytes);
                bytes[..given.len()].copy_from_slice(&given);
                memory.write_bytes(offset, &bytes);
                Ok(given.len())
            }
        }
    }

    fn reset(&self) -> Result<(), Failure> {
        let state = &mut *self.state.borrow_mut();
        state.resets += 1;
        if state.is_gone {
            return Err(Failure::Gone);
        }
        if state.is_dead {
            return Err(Failure::Device(Fault::Silent));
        }
        state.step = Step::Command;
        Ok(())
    }

    fn own(&self) -> Shared<'_> {
        Shared::new(&self.own, &ADDRESSES[..OWN_PAGES])
    }

    fn own_loan(&self) -> u8 {
        OWN_LOAN
    }

    fn now(&self) -> u64 {
        self.time.get()
    }

    fn rest(&self, nanoseconds: u64) {
        self.time.set(self.time.get() + nanoseconds);
    }
}

const FINE: Status = Status { result: 0, left: 0, stalls: 0, wrong: None };

impl State {
    fn take(&mut self, bytes: &[u8], now: u64) -> Result<(), Fault> {
        match self.step.clone() {
            Step::Command => self.start(bytes, now),
            Step::Takes(len, first, kept, status) => {
                assert_eq!(bytes.len(), len, "that is not what the command says");
                for (index, sector) in bytes[..kept].as_chunks::<SECTOR>().0.iter().enumerate() {
                    self.cache.insert(first + index as u32, *sector);
                }
                self.step = Step::Status(status);
                match status.wrong {
                    Some(Wrong::SilentAtData) => self.is_stuck(Fault::Silent),
                    Some(Wrong::NoiseAtData) => self.is_stuck(Fault::Broken),
                    _ if kept < len && status.wrong != Some(Wrong::HalfAndPads) => Err(Fault::Unable),
                    _ => Ok(()),
                }
            }
            Step::Stuck(fault) => Err(fault),
            step => panic!("nothing should go there in {step:?}"),
        }
    }

    fn is_stuck<T>(&mut self, fault: Fault) -> Result<T, Fault> {
        self.step = Step::Stuck(if fault == Fault::Broken { Fault::Silent } else { fault });
        Err(fault)
    }

    fn give(&mut self, len: usize) -> Result<Vec<u8>, Fault> {
        match self.step.clone() {
            Step::Gives(data, wanted, status) => {
                assert_eq!(len, wanted, "that is not what the command says");
                self.step = Step::Status(status);
                match status.wrong {
                    Some(Wrong::SilentAtData) => self.is_stuck(Fault::Silent),
                    Some(Wrong::NoiseAtData) => self.is_stuck(Fault::Broken),
                    _ if data.is_empty() => Err(Fault::Unable),
                    _ => Ok(data),
                }
            }
            Step::Status(status) => self.give_status(status, len),
            Step::Stuck(fault) => Err(fault),
            step => panic!("nothing should come from there in {step:?}"),
        }
    }

    fn give_status(&mut self, status: Status, len: usize) -> Result<Vec<u8>, Fault> {
        assert_eq!(len, 13, "the status has another size");
        if status.stalls > 0 {
            self.step = Step::Status(Status { stalls: status.stalls - 1, ..status });
            return Err(Fault::Unable);
        }
        let mut block = b"USBS".to_vec();
        block.extend(self.tag.to_le_bytes());
        block.extend(status.left.to_le_bytes());
        block.push(status.result);
        self.step = Step::Command;
        match status.wrong {
            Some(Wrong::OtherTag) => block[4] ^= 1,
            Some(Wrong::OtherSignature) => block[3] = b'C',
            Some(Wrong::ShortStatus) => block.truncate(12),
            Some(Wrong::PhaseError) => block[12] = 2,
            Some(Wrong::StrangeStatus) => block[12] = 5,
            Some(Wrong::TooMuchLeft) => block[8..12].fill(0xff),
            Some(Wrong::SilentAtStatus | Wrong::SilentAtStatusOnceDone) => {
                return self.is_stuck(Fault::Silent);
            }
            Some(Wrong::NoiseAtStatus) => return self.is_stuck(Fault::Broken),
            _ => return Ok(block),
        }
        // Whatever comes next, it is lost until it is reset.
        self.step = Step::Stuck(Fault::Unable);
        Ok(block)
    }

    /// BOT, section 6.2, and then the command.
    fn start(&mut self, block: &[u8], now: u64) -> Result<(), Fault> {
        assert_eq!((block.len(), &block[..4]), (31, &b"USBC"[..]), "it is not a command");
        let word = |at: usize| u32::from_le_bytes(block[at..at + 4].try_into().unwrap());
        let (tag, len, flags, unit, count) = (word(4), word(8), block[12], block[13], block[14]);
        assert!(flags & 0x7f == 0 && unit == 0 && (1..=16).contains(&count), "it has something strange");
        assert_ne!(tag, self.tag, "the tag is that of the last one");
        self.tag = tag;
        let (command, rest) = block[15..].split_at(count.into());
        assert!(rest.iter().all(|byte| *byte == 0));
        let (is_in, len) = (flags != 0, len as usize);
        let is_sense = command[0] == 3;
        let wrong = match self.is_for_sense == is_sense {
            true => self.wrongs.pop_front().flatten(),
            false => None,
        };
        self.commands.push(command[0]);
        match wrong {
            Some(Wrong::RefusesCommand) => return self.is_stuck(Fault::Unable),
            Some(Wrong::SilentAtCommand) => return self.is_stuck(Fault::Silent),
            Some(Wrong::LosesSomething) => {
                // Even those that stay were not safe.
                let mut index = 0;
                self.cache.retain(|_, _| {
                    index += 1;
                    index % 2 == 0
                });
                self.sense = Some((0x71, 4, 0x44, 0));
                self.fail(len, is_in, wrong);
                return Ok(());
            }
            Some(Wrong::Restarts) => {
                self.cache.clear();
                self.news.push_back((6, 0x29, 0));
            }
            Some(Wrong::IsChanged) => {
                self.cache.clear();
                self.medium.iter_mut().for_each(|sector| *sector = sector_with(!0));
                self.news.push_back((6, 0x28, 0));
            }
            Some(Wrong::IsTakenOut) => {
                self.cache.clear();
                self.sense = Some((0x70, 2, 0x3a, 0));
                self.fail(len, is_in, wrong);
                return Ok(());
            }
            Some(Wrong::Dies) => {
                self.is_dead = true;
                return Err(Fault::Silent);
            }
            Some(Wrong::IsUnplugged) => {
                self.is_gone = true;
                return Err(Fault::Silent);
            }
            Some(Wrong::Says(key, code, more)) => {
                self.sense = Some((0x70, key, code, more));
                self.fail(len, is_in, wrong);
                return Ok(());
            }
            _ => (),
        }
        self.obey(command, len, is_in, now, wrong);
        Ok(())
    }

    /// It does not do it, and there is no data.
    fn fail(&mut self, len: usize, is_in: bool, wrong: Option<Wrong>) {
        let status = Status { result: 1, left: len as u32, stalls: 0, wrong };
        self.step = match len {
            0 => Step::Status(status),
            _ if is_in => Step::Gives(Vec::new(), len, status),
            _ => Step::Takes(len, 0, 0, status),
        };
    }

    fn obey(&mut self, command: &[u8], len: usize, is_in: bool, now: u64, wrong: Option<Wrong>) {
        let is_question = matches!(command[0], 3 | 0x12);
        // SCSI, section 2.4.1.5: some commands work all the same, and do not take that away.
        if !is_question && let Some((key, code, more)) = self.news.pop_front() {
            self.sense = Some((0x70, key, code, more));
            return self.fail(len, is_in, wrong);
        }
        if !is_question && now < self.ready_at {
            self.sense = Some((0x70, 2, 4, 1));
            return self.fail(len, is_in, wrong);
        }
        let long = |at: usize| u32::from_be_bytes(command[at..at + 4].try_into().unwrap());
        let answer = match *command {
            [0, 0, 0, 0, 0, 0] => return self.end(len, None, wrong),
            [3, 0, 0, 0, most, 0] => {
                assert_eq!((usize::from(most), is_in), (len, true));
                let (first, key, code, more) = self.sense.take().unwrap_or((0x70, 0, 0, 0));
                let mut answer = vec![0; 18];
                (answer[0], answer[2], answer[7]) = (first, key, 10);
                (answer[12], answer[13]) = (code, more);
                answer
            }
            [0x12, 0, 0, high, low, 0] => {
                assert_eq!((usize::from(u16::from_be_bytes([high, low])), is_in), (len, true));
                let mut answer = vec![b' '; 36];
                answer[..8].copy_from_slice(&[self.kind, 0x80, 4, 2, 31, 0, 0, 0]);
                answer
            }
            [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0] => {
                assert_eq!((len, is_in), (8, true));
                [self.last_sector.to_be_bytes(), self.sector_size.to_be_bytes()].concat()
            }
            [kind @ (0x28 | 0x2a), 0, _, _, _, _, 0, high, low, 0] => {
                let (first, count) = (long(2), usize::from(u16::from_be_bytes([high, low])));
                assert_eq!((count * SECTOR, is_in), (len, kind == 0x28));
                assert!(count > 0 && first as usize + count <= self.medium.len(), "there is nothing there");
                if kind == 0x2a {
                    return self.start_to_write(first, len, wrong);
                }
                (first..first + count as u32).flat_map(|sector| self.look_at(sector)).collect()
            }
            [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0] if self.knows_sync => {
                self.sync();
                return self.end(len, None, wrong);
            }
            [0x35, ..] => {
                self.sense = Some((0x70, 5, 0x20, 0));
                return self.fail(len, is_in, wrong);
            }
            _ => panic!("it does not know what {command:x?} is"),
        };
        self.end(len, Some(answer), wrong);
    }

    /// What anybody who reads gets.
    pub fn look_at(&self, sector: u32) -> Sector {
        self.cache.get(&sector).copied().unwrap_or(self.medium[sector as usize])
    }

    fn sync(&mut self) {
        std::mem::take(&mut self.cache)
            .into_iter()
            .for_each(|(sector, data)| self.medium[sector as usize] = data);
    }

    fn start_to_write(&mut self, first: u32, len: usize, wrong: Option<Wrong>) {
        if self.is_protected {
            self.sense = Some((0x70, 7, 0x27, 0));
            return self.fail(len, false, wrong);
        }
        let half = (len / 2).next_multiple_of(SECTOR).min(len - SECTOR);
        let (kept, status) = self.result(len, half, wrong);
        self.step = Step::Takes(len, first, kept, status);
    }

    /// How much of the data moves, and what the status says.
    fn result(&mut self, len: usize, half: usize, wrong: Option<Wrong>) -> (usize, Status) {
        let fine = Status { wrong, ..FINE };
        let left = (len - half) as u32;
        match wrong {
            Some(Wrong::Half | Wrong::HalfAndPads) => (half, Status { left, ..fine }),
            Some(Wrong::HalfAndLies) => (half, fine),
            Some(Wrong::SaysAfterHalf(key, code, more)) => {
                self.sense = Some((0x70, key, code, more));
                (half, Status { result: 1, left, ..fine })
            }
            Some(Wrong::Recovered) => {
                self.sense = Some((0x70, 1, 0x17, 1));
                (len, Status { result: 1, ..fine })
            }
            Some(Wrong::StallsAtStatus(stalls)) => (len, Status { stalls, ..fine }),
            _ => (len, fine),
        }
    }

    fn end(&mut self, len: usize, answer: Option<Vec<u8>>, wrong: Option<Wrong>) {
        let (count, status) = self.result(len, len / 2, wrong);
        self.step = match answer {
            None => Step::Status(status),
            Some(mut answer) => {
                answer.truncate(count);
                if wrong == Some(Wrong::HalfAndPads) {
                    answer.resize(len, 0xee);
                }
                Step::Gives(answer, len, status)
            }
        };
    }
}
