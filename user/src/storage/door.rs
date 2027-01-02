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

//! What a program can do with a partition of a disk, through the door that it gets (docs/adr/0019).
//!
//! It does not see the rest of the disk. For each partition there are two doors: with one of them, only `init`
//! decides who has it, it can be written too. When the disk is not there any more, the door and its connections
//! are closed.

use core::fmt;

use alisio_abi::program::*;

use super::gpt::Partition;
use super::{Place, SECTOR};
use crate::birth::DEVICE;
use crate::doors::connect;
use crate::messages::ask;
use crate::objects::{Owned, copy};
use crate::usb::loans;
use crate::usb::memory::PAGE;
use crate::waits::after;

/// How many bytes can be read or written at once.
pub const MOST_AT_ONCE: usize = 1 << 16;

/// A message from a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// What is it? The answer is a [`Description`].
    Describe,
    /// The disk can read and write the first pages of that memory, as many as this, until the client goes or
    /// gives this back. The answer is a number for it, in a byte.
    Lend(Handle, u8),
    GiveBack(u8),
    Read(Piece),
    Write(Piece),
    /// All that was written before this has to be safe. See [`Fault::Lost`].
    Sync,
}

/// Some sectors, and where they are in something that the client has lent, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    /// The first one, from the start of the partition.
    pub first: u64,
    pub count: u32,
    pub loan: u8,
    pub offset: u32,
}

impl Piece {
    /// The place in that loan, which has as many pages as that, if it is there.
    pub fn place(&self, pages: u8) -> Option<Place> {
        let len = (self.count as usize).checked_mul(SECTOR).filter(|len| *len <= MOST_AT_ONCE)?;
        let is_there = loans::is_there(pages.into(), self.offset as usize, len);
        is_there.then_some(Place { loan: self.loan, offset: self.offset, len: len as u32 })
    }

    /// Where they are in the disk, if the partition has them.
    pub fn first_in(&self, partition: &Partition) -> Option<u64> {
        let end = self.first.checked_add(self.count.into())?;
        (end <= partition.count).then(|| partition.start + self.first)
    }
}

/// Why something has not been done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Fault {
    /// This program cannot ask for that, or it is a mistake.
    Refused = 1,
    /// The disk cannot do it, at least now. If it was to write, nobody knows what there is in those sectors.
    Failed = 2,
    /// Nobody can write in that disk.
    Protected = 3,
    /// The disk has not kept something that was written after the last time that all was safe. Nobody knows what.
    Lost = 4,
    /// The disk is of no use any more.
    Over = 5,
}

/// What comes back: something, or why not.
pub type Answer<'a> = Result<&'a [u8], Fault>;

impl Request {
    const DESCRIBE: u8 = 1;
    const LEND: u8 = 2;
    const GIVE_BACK: u8 = 3;
    const READ: u8 = 4;
    const WRITE: u8 = 5;
    const SYNC: u8 = 6;

    pub fn write(self, letter: &mut Letter) {
        let move_it = |kind, Piece { first, count, loan, offset }: Piece, letter: &mut Letter| {
            let mut bytes = [0; 18];
            (bytes[0], bytes[1]) = (kind, loan);
            bytes[2..10].copy_from_slice(&first.to_le_bytes());
            bytes[10..14].copy_from_slice(&count.to_le_bytes());
            bytes[14..].copy_from_slice(&offset.to_le_bytes());
            letter.write(&bytes, &[]);
        };
        match self {
            Self::Describe => letter.write(&[Self::DESCRIBE], &[]),
            Self::Lend(memory, pages) => letter.write(&[Self::LEND, pages], &[memory]),
            Self::GiveBack(loan) => letter.write(&[Self::GIVE_BACK, loan], &[]),
            Self::Read(piece) => move_it(Self::READ, piece, letter),
            Self::Write(piece) => move_it(Self::WRITE, piece, letter),
            Self::Sync => letter.write(&[Self::SYNC], &[]),
        }
    }

    pub fn read(letter: &Letter) -> Option<Self> {
        match (letter.bytes(), letter.handles()) {
            (&[Self::LEND, pages], &[memory]) => Some(Self::Lend(memory, pages)),
            (_, [_, ..]) => None,
            (&[Self::DESCRIBE], []) => Some(Self::Describe),
            (&[Self::GIVE_BACK, loan], []) => Some(Self::GiveBack(loan)),
            (&[Self::SYNC], []) => Some(Self::Sync),
            (&[kind @ (Self::READ | Self::WRITE), loan, ref rest @ ..], []) => {
                let (first, rest) = rest.split_first_chunk()?;
                let (count, offset) = rest.split_first_chunk()?;
                let piece = Piece {
                    first: u64::from_le_bytes(*first),
                    count: u32::from_le_bytes(*count),
                    loan,
                    offset: u32::from_le_bytes(offset.try_into().ok()?),
                };
                Some(if kind == Self::READ { Self::Read(piece) } else { Self::Write(piece) })
            }
            _ => None,
        }
    }
}

pub fn write_answer(answer: Answer, letter: &mut Letter) {
    match answer {
        Ok(data) => {
            letter.write(&[0], &[]);
            letter.bytes[1..=data.len()].copy_from_slice(data);
            letter.len += data.len() as u32;
        }
        Err(fault) => letter.write(&[fault as u8], &[]),
    }
}

fn read_answer(letter: &Letter) -> Option<Answer<'_>> {
    match letter.bytes().split_first()? {
        (0, data) => Some(Ok(data)),
        (kind, []) => {
            let all = [Fault::Refused, Fault::Failed, Fault::Protected, Fault::Lost, Fault::Over];
            all.into_iter().find(|fault| *fault as u8 == *kind).map(Err)
        }
        _ => None,
    }
}

/// What there is behind a door.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    pub partition: Partition,
    /// Whether it can be written from there. The disk could be protected all the same.
    pub can_write: bool,
}

impl Description {
    pub const LEN: usize = 53;

    pub fn write(&self) -> [u8; Self::LEN] {
        let Partition { number, kind, id, start, count } = self.partition;
        let mut bytes = [0; Self::LEN];
        bytes[0] = self.can_write.into();
        bytes[1..5].copy_from_slice(&number.to_le_bytes());
        bytes[5..21].copy_from_slice(&kind);
        bytes[21..37].copy_from_slice(&id);
        bytes[37..45].copy_from_slice(&start.to_le_bytes());
        bytes[45..].copy_from_slice(&count.to_le_bytes());
        bytes
    }

    pub fn read(bytes: &[u8]) -> Option<Self> {
        let (&[can_write], rest) = bytes.split_first_chunk()?;
        let (number, rest) = rest.split_first_chunk()?;
        let (kind, rest) = rest.split_first_chunk()?;
        let (id, rest) = rest.split_first_chunk()?;
        let (start, rest) = rest.split_first_chunk()?;
        let [start, count] = [*start, rest.try_into().ok()?].map(u64::from_le_bytes);
        let partition = Partition { number: u32::from_le_bytes(*number), kind: *kind, id: *id, start, count };
        Some(Self { partition, can_write: can_write == 1 })
    }
}

/// Why something that a client has asked for has not been done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The disk is not there any more, or its driver.
    Gone,
    Disk(Fault),
    Kernel(Error),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Gone | Self::Disk(Fault::Over) => "the disk is not there any more",
            Self::Disk(Fault::Refused) => "the disk is not for that",
            Self::Disk(Fault::Failed) => "the disk fails",
            Self::Disk(Fault::Protected) => "nobody can write in the disk",
            Self::Disk(Fault::Lost) => "the disk loses what is written",
            Self::Kernel(error) => return write!(f, "the kernel says {error:?}"),
        })
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        if error == Error::CLOSED { Self::Gone } else { Self::Kernel(error) }
    }
}

/// The partition that a program uses.
#[derive(Debug)]
pub struct Volume(Owned);

impl Volume {
    /// More than what its driver takes with a disk that does not answer.
    const LONGEST_WAIT: u64 = 600_000_000_000;

    /// The program has got a door with the name [`DEVICE`].
    pub fn open(own: &crate::birth::Own) -> Result<Self, Failure> {
        Self::behind(own.find(DEVICE).ok_or(Failure::Disk(Fault::Refused))?)
    }

    pub fn behind(door: Handle) -> Result<Self, Failure> {
        Ok(Self(connect(door, after(Self::LONGEST_WAIT))?))
    }

    /// To know when it is closed.
    pub fn channel(&self) -> Handle {
        self.0.get()
    }

    pub fn describe(&self) -> Result<Description, Failure> {
        let mut letter = Letter::EMPTY;
        let bytes = self.ask(Request::Describe, &mut letter)?;
        Description::read(bytes).ok_or(Failure::Disk(Fault::Refused))
    }

    /// Lets the disk use the first pages of a memory of this program, which nobody else should be changing.
    /// Gives a number for it.
    pub fn lend(&self, memory: Handle, pages: usize) -> Result<u8, Failure> {
        let pages = pages.try_into().map_err(|_| Failure::Disk(Fault::Refused))?;
        // The driver has to lend it to that of the controller.
        let rights = Rights::READ.and(Rights::WRITE).and(Rights::COPY).and(Rights::SEND);
        let copy = Owned::new(copy(memory, rights)?);
        let mut letter = Letter::EMPTY;
        Request::Lend(copy.get(), pages).write(&mut letter);
        let result = ask(self.0.get(), &mut letter, after(Self::LONGEST_WAIT));
        // If nobody has got it, it still is there (see `CALL`).
        if result.is_ok() || letter.count == 0 {
            copy.release();
        }
        result?;
        match Self::understand(&letter)? {
            &[loan] => Ok(loan),
            _ => Err(Failure::Disk(Fault::Refused)),
        }
    }

    pub fn give_back(&self, loan: u8) -> Result<(), Failure> {
        self.ask(Request::GiveBack(loan), &mut { Letter::EMPTY }).map(drop)
    }

    pub fn read(&self, piece: Piece) -> Result<(), Failure> {
        self.ask(Request::Read(piece), &mut { Letter::EMPTY }).map(drop)
    }

    /// It is safe after a [`Self::sync`].
    pub fn write(&self, piece: Piece) -> Result<(), Failure> {
        self.ask(Request::Write(piece), &mut { Letter::EMPTY }).map(drop)
    }

    pub fn sync(&self) -> Result<(), Failure> {
        self.ask(Request::Sync, &mut { Letter::EMPTY }).map(drop)
    }

    /// Sends that, and gives what comes back, which is in that letter.
    pub fn ask<'a>(&self, request: Request, letter: &'a mut Letter) -> Result<&'a [u8], Failure> {
        request.write(letter);
        ask(self.0.get(), letter, after(Self::LONGEST_WAIT))?;
        Self::understand(letter)
    }

    fn understand(letter: &Letter) -> Result<&[u8], Failure> {
        read_answer(letter).unwrap_or(Err(Fault::Refused)).map_err(Failure::Disk)
    }
}

const _: () = assert!(MOST_AT_ONCE.is_multiple_of(PAGE));

#[cfg(test)]
mod tests {
    use super::*;

    const PARTITION: Partition = Partition { number: 3, kind: [1; 16], id: [2; 16], start: 2048, count: 100 };
    const PIECE: Piece = Piece { first: 1 << 40 | 7, count: 0x1234_5678, loan: 9, offset: 0x9abc_def0 };

    #[test]
    fn a_request_is_understood_at_the_other_side() {
        for request in [
            Request::Describe,
            Request::Lend(Handle(3), 32),
            Request::GiveBack(7),
            Request::Read(PIECE),
            Request::Write(PIECE),
            Request::Sync,
        ] {
            let mut letter = Letter::EMPTY;
            request.write(&mut letter);
            assert_eq!(Request::read(&letter), Some(request));
            letter.count += 1;
            assert_eq!(Request::read(&letter), None, "nobody wants that object");
        }
        for wrong in [&[][..], &[0], &[1, 1], &[2, 1], &[3], &[4; 17], &[4; 19], &[5; 17], &[6, 1], &[7]] {
            let mut letter = Letter::EMPTY;
            letter.write(wrong, &[]);
            assert_eq!(Request::read(&letter), None, "{wrong:?}");
        }
    }

    #[test]
    fn an_answer_is_understood_at_the_other_side() {
        let faults = [Fault::Refused, Fault::Failed, Fault::Protected, Fault::Lost, Fault::Over].map(Err);
        for answer in [Ok(&[][..]), Ok(&[1, 2, 3])].into_iter().chain(faults) {
            let mut letter = Letter::EMPTY;
            write_answer(answer, &mut letter);
            assert_eq!(read_answer(&letter), Some(answer));
        }
        for wrong in [&[][..], &[6], &[1, 0]] {
            let mut letter = Letter::EMPTY;
            letter.write(wrong, &[]);
            assert_eq!(read_answer(&letter), None, "{wrong:?}");
        }
        for can_write in [false, true] {
            let description = Description { partition: PARTITION, can_write };
            let bytes = description.write();
            assert_eq!(Description::read(&bytes), Some(description));
            assert_eq!(Description::read(&bytes[1..]), None);
        }
    }

    #[test]
    fn nobody_reaches_what_is_not_in_the_partition() {
        let first = |first, count| Piece { first, count, ..PIECE }.first_in(&PARTITION);
        assert_eq!([first(0, 100), first(99, 1), first(1, 99)], [Some(2048), Some(2147), Some(2049)]);
        assert_eq!([first(0, 101), first(100, 1), first(99, 2), first(u64::MAX, 1)], [None; 4]);
        assert_eq!([first(u64::MAX - 2047, 1), first(u64::MAX, u32::MAX)], [None; 2]);
    }

    #[test]
    fn nobody_reaches_what_is_not_lent() {
        let place = |offset, count, pages| Piece { offset, count, ..PIECE }.place(pages);
        assert_eq!(place(0x1200, 5, 2), Some(Place { loan: 9, offset: 0x1200, len: 2560 }));
        assert!(place(0, 128, 16).is_some() && place(0x1000, 128, 17).is_some());
        assert_eq!(place(0, 129, 32), None, "it is too much");
        assert_eq!(place(1, 128, 32), None, "it touches one more page");
        assert_eq!([place(0, 0, 1), place(0, 9, 1), place(0x201, 7, 1), place(!0, 1, 1)], [None; 4]);
        assert_eq!(place(0, 1 << 23, 32), None, "that is 4 GiB");
        assert!(place(0x200, 7, 1).is_some());
    }
}
