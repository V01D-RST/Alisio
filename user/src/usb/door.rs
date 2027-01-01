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

//! What the driver of an interface can ask `usb` for, through the door that it gets (docs/adr/0018).
//!
//! It does not see the other interfaces of its device, or the controller. When the device is not there any
//! more, the door and the connection are closed.

use alisio_abi::program::*;

use super::blocks::Setup;
use super::contexts::Kind;
use super::descriptors::{self, MOST_ENDPOINTS};
use super::devices::{MOST_SENT, Problem};
use super::loans::{MOST_LOANS, MOST_PAGES};
use crate::birth::DEVICE;
use crate::devices::{Connection, Identity};
use crate::doors::connect;
use crate::messages::{ask, receive, send};
use crate::objects::{Owned, copy};
use crate::waits::after;

/// The longest data that a device can give to a request.
pub const MOST_ASKED: usize = 2048;

/// A message from a driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request<'a> {
    /// What is it? The answer is a [`Description`].
    Describe,
    /// This is for the device, with the data that goes with it. The answer is what comes from there.
    Control(Setup, &'a [u8]),
    /// Something from the endpoint with that address, when there is anything. Nobody waits for the answer: it
    /// comes as another message, and before it there can be other answers. See [`Data`].
    Read(u8),
    /// The device can read and write the first pages of that memory, as many as this, until the driver goes or
    /// gives this back. The answer is a number for it, in a byte.
    Lend(Handle, u8),
    /// That one is not needed any more. If something moves there now, it goes on until it ends.
    GiveBack(u8),
    /// The answer comes when it ends, and is how much has moved: four bytes.
    Move(Part),
    /// Both sides have to forget all that the endpoints of bulk were doing.
    StartAgain,
}

/// What moves at once: through the endpoint with that address, which says whether it comes or goes, and that part
/// of something that the driver has lent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub address: u8,
    pub loan: u8,
    pub offset: u32,
    pub len: u32,
}

/// What comes after that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer<'a> {
    Done(&'a [u8]),
    Failed(Fault),
    /// This program cannot ask for that, or not now.
    Refused,
}

/// Why the device has not done it. In any case, it can be asked for something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Fault {
    /// It says that it does not do that.
    Unable = 1,
    /// It does not answer.
    Silent = 2,
    /// Nobody understands what it says.
    Broken = 3,
}

impl From<Problem> for Fault {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Refused => Self::Unable,
            Problem::Silent => Self::Silent,
            _ => Self::Broken,
        }
    }
}

impl<'a> Request<'a> {
    const DESCRIBE: u8 = 1;
    const CONTROL: u8 = 2;
    const READ: u8 = 3;
    const LEND: u8 = 4;
    const GIVE_BACK: u8 = 5;
    const MOVE: u8 = 6;
    const START_AGAIN: u8 = 7;

    pub fn write(self, letter: &mut Letter) {
        match self {
            Self::Describe => write(letter, &[&[Self::DESCRIBE]]),
            Self::Control(setup, sent) => write(letter, &[&[Self::CONTROL], &setup.0, sent]),
            Self::Read(address) => write(letter, &[&[Self::READ, address]]),
            Self::Lend(memory, count) => letter.write(&[Self::LEND, count], &[memory]),
            Self::GiveBack(loan) => write(letter, &[&[Self::GIVE_BACK, loan]]),
            Self::Move(Part { address, loan, offset, len }) => {
                write(letter, &[&[Self::MOVE, address, loan], &offset.to_le_bytes(), &len.to_le_bytes()]);
            }
            Self::StartAgain => write(letter, &[&[Self::START_AGAIN]]),
        }
    }

    pub fn read(letter: &'a Letter) -> Option<Self> {
        let (kind, rest) = letter.bytes().split_first()?;
        if let ([memory], Self::LEND, &[count]) = (letter.handles(), *kind, rest) {
            return Some(Self::Lend(*memory, count));
        }
        match (*kind, rest) {
            _ if !letter.handles().is_empty() => None,
            (Self::DESCRIBE, []) => Some(Self::Describe),
            (Self::CONTROL, _) => {
                let (setup, sent) = rest.split_first_chunk()?;
                (sent.len() <= MOST_SENT).then_some(Self::Control(Setup(*setup), sent))
            }
            (Self::READ, &[address]) => Some(Self::Read(address)),
            (Self::GIVE_BACK, &[loan]) => Some(Self::GiveBack(loan)),
            (Self::MOVE, &[address, loan, a, b, c, d, e, f, g, h]) => {
                let [offset, len] = [[a, b, c, d], [e, f, g, h]].map(u32::from_le_bytes);
                Some(Self::Move(Part { address, loan, offset, len }))
            }
            (Self::START_AGAIN, []) => Some(Self::StartAgain),
            _ => None,
        }
    }
}

fn write(letter: &mut Letter, parts: &[&[u8]]) {
    letter.write(&[], &[]);
    for part in parts {
        let len = letter.len as usize;
        letter.bytes[len..len + part.len()].copy_from_slice(part);
        letter.len += part.len() as u32;
    }
}

/// Whether the driver of the interface with that number can ask its device for this. What is for the whole
/// device, or for another interface, could be used against others, and nobody knows what is of its maker.
pub fn is_allowed(setup: Setup, number: u8) -> bool {
    /// Who has to answer, and who says what the request means (USB 2.0, table 9-2).
    const RECIPIENT: u8 = 0x1f;
    const INTERFACE: u8 = 1;
    const KIND: u8 = 3 << 5;
    const STANDARD: u8 = 0 << 5;
    const CLASS: u8 = 1 << 5;
    let [what, _, _, _, index, ..] = setup.0;
    let is_known = match what & KIND {
        // The others change which endpoints there are.
        STANDARD => setup.is_in(),
        kind => kind == CLASS,
    };
    is_known && what & RECIPIENT == INTERFACE && index == number && usize::from(setup.len()) <= MOST_ASKED
}

impl<'a> Answer<'a> {
    const DONE: u8 = 0;
    const FAILED: u8 = 1;
    const REFUSED: u8 = 2;

    /// After something else, or nothing.
    pub fn write(self, letter: &mut Letter, before: &[u8]) {
        match self {
            Self::Done(data) => write(letter, &[before, &[Self::DONE], data]),
            Self::Failed(fault) => write(letter, &[before, &[Self::FAILED, fault as u8]]),
            Self::Refused => write(letter, &[before, &[Self::REFUSED]]),
        }
    }

    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let (kind, rest) = bytes.split_first()?;
        match (*kind, rest) {
            (Self::DONE, data) => Some(Self::Done(data)),
            (Self::FAILED, &[fault]) => {
                let all = [Fault::Unable, Fault::Silent, Fault::Broken];
                all.into_iter().find(|other| *other as u8 == fault).map(Self::Failed)
            }
            (Self::REFUSED, []) => Some(Self::Refused),
            _ => None,
        }
    }
}

/// The answer to [`Request::Read`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Data<'a> {
    pub address: u8,
    pub answer: Answer<'a>,
}

impl<'a> Data<'a> {
    pub fn write(self, letter: &mut Letter) {
        self.answer.write(letter, &[self.address]);
    }

    fn read(letter: &'a Letter) -> Option<Self> {
        let (address, answer) = letter.bytes().split_first()?;
        Some(Self { address: *address, answer: Answer::read(answer)? })
    }
}

/// What an interface is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    pub identity: Identity,
    /// How its device calls it.
    pub number: u8,
    pub endpoints: [Option<Endpoint>; MOST_ENDPOINTS],
}

/// Where data comes from, or goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub address: u8,
    pub kind: Kind,
    pub max_packet: u16,
}

impl From<descriptors::Endpoint> for Endpoint {
    fn from(endpoint: descriptors::Endpoint) -> Self {
        let descriptors::Endpoint { address, kind, max_packet, .. } = endpoint;
        Self { address, kind, max_packet }
    }
}

impl Description {
    const FIRST: usize = 9;
    const EACH: usize = 4;
    pub const MOST: usize = Self::FIRST + MOST_ENDPOINTS * Self::EACH;

    /// Gives how much of `bytes` it takes.
    pub fn write(&self, bytes: &mut [u8; Self::MOST]) -> usize {
        let Identity { vendor, model, class, .. } = self.identity;
        bytes[..2].copy_from_slice(&vendor.to_le_bytes());
        bytes[2..4].copy_from_slice(&model.to_le_bytes());
        bytes[4..8].copy_from_slice(&class.to_le_bytes());
        bytes[8] = self.number;
        let mut len = Self::FIRST;
        for Endpoint { address, kind, max_packet } in self.endpoints.iter().flatten() {
            let [low, high] = max_packet.to_le_bytes();
            bytes[len..len + Self::EACH].copy_from_slice(&[*address, *kind as u8, low, high]);
            len += Self::EACH;
        }
        len
    }

    fn read(bytes: &[u8]) -> Option<Self> {
        let (&[a, b, c, d, e, f, g, h, number], rest) = bytes.split_first_chunk::<{ Self::FIRST }>()?;
        let identity = Identity {
            connection: Connection::Usb,
            vendor: u16::from_le_bytes([a, b]),
            model: u16::from_le_bytes([c, d]),
            class: u32::from_le_bytes([e, f, g, h]),
        };
        let (all, []) = rest.as_chunks::<{ Self::EACH }>() else { return None };
        let mut endpoints = [None; MOST_ENDPOINTS];
        for (index, &[address, kind, low, high]) in all.iter().enumerate() {
            let kinds = [Kind::BulkOut, Kind::BulkIn, Kind::InterruptOut, Kind::InterruptIn];
            let kind = kinds.into_iter().find(|other| *other as u8 == kind)?;
            let max_packet = u16::from_le_bytes([low, high]);
            *endpoints.get_mut(index)? = Some(Endpoint { address, kind, max_packet });
        }
        Some(Self { identity, number, endpoints })
    }
}

/// Why something that a driver has asked for has not been done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The device is not there any more, or nobody can reach it.
    Gone,
    Device(Fault),
    /// It is not something that this program can ask for, or it is a mistake.
    Refused,
    Kernel(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        if error == Error::CLOSED { Self::Gone } else { Self::Kernel(error) }
    }
}

const _: () = assert!(MOST_LOANS <= 1 << u8::BITS && MOST_PAGES < 1 << u8::BITS, "it does not fit in a byte");

/// The interface that a program drives.
#[derive(Debug)]
pub struct Interface(Owned);

impl Interface {
    /// What takes the longest is to move data to a device that does not answer: 30 seconds, and what it was
    /// doing for others.
    const LONGEST_WAIT: u64 = 120_000_000_000;

    /// The program has got a door with the name [`DEVICE`]. If another one was using it, that one cannot any
    /// more.
    pub fn open(own: &crate::birth::Own) -> Result<Self, Failure> {
        let door = own.find(DEVICE).ok_or(Failure::Refused)?;
        Ok(Self(connect(door, after(Self::LONGEST_WAIT))?))
    }

    /// To wait for the messages that [`Self::take`] reads.
    pub fn channel(&self) -> Handle {
        self.0.get()
    }

    pub fn describe(&self) -> Result<Description, Failure> {
        let mut letter = Letter::EMPTY;
        let bytes = self.ask(Request::Describe, &mut letter)?;
        Description::read(bytes).ok_or(Failure::Refused)
    }

    /// Asks the device for something, and waits until it has done it. Gives what comes, which is in that letter.
    pub fn control<'a>(
        &self,
        setup: Setup,
        sent: &[u8],
        letter: &'a mut Letter,
    ) -> Result<&'a [u8], Failure> {
        self.ask(Request::Control(setup, sent), letter)
    }

    /// Lets the device use the first pages of a memory of this program, which nobody else should be changing.
    /// Gives a number for it.
    pub fn lend(&self, memory: Handle, pages: usize) -> Result<u8, Failure> {
        let count = pages.try_into().map_err(|_| Failure::Refused)?;
        let copy = Owned::new(copy(memory, Rights::READ.and(Rights::WRITE).and(Rights::SEND))?);
        let mut letter = Letter::EMPTY;
        Request::Lend(copy.get(), count).write(&mut letter);
        let result = ask(self.0.get(), &mut letter, after(Self::LONGEST_WAIT));
        // If nobody has got it, it still is there (see `CALL`).
        if result.is_ok() || letter.count == 0 {
            copy.release();
        }
        result?;
        match Self::read(&letter)? {
            &[loan] => Ok(loan),
            _ => Err(Failure::Refused),
        }
    }

    /// The device cannot use that one any more, when it finishes what it is doing there.
    pub fn give_back(&self, loan: u8) -> Result<(), Failure> {
        self.ask(Request::GiveBack(loan), &mut { Letter::EMPTY }).map(drop)
    }

    /// Moves that, and waits until it ends. Gives how much has moved: a device can always give less.
    pub fn transfer(&self, part: Part) -> Result<usize, Failure> {
        let mut letter = Letter::EMPTY;
        let moved = self.ask(Request::Move(part), &mut letter)?.try_into().map_err(|_| Failure::Refused)?;
        Ok(u32::from_le_bytes(moved) as usize)
    }

    /// Makes the endpoints of bulk start from nothing, at both sides.
    pub fn start_again(&self) -> Result<(), Failure> {
        self.ask(Request::StartAgain, &mut { Letter::EMPTY }).map(drop)
    }

    fn ask<'a>(&self, request: Request, letter: &'a mut Letter) -> Result<&'a [u8], Failure> {
        request.write(letter);
        ask(self.0.get(), letter, after(Self::LONGEST_WAIT))?;
        Self::read(letter)
    }

    fn read(letter: &Letter) -> Result<&[u8], Failure> {
        match Answer::read(letter.bytes()) {
            Some(Answer::Done(data)) => Ok(data),
            Some(Answer::Failed(fault)) => Err(Failure::Device(fault)),
            Some(Answer::Refused) | None => Err(Failure::Refused),
        }
    }

    /// Starts to wait for something from that endpoint: once, and not again until it comes.
    pub fn start_reading(&self, address: u8, letter: &mut Letter) -> Result<(), Failure> {
        Request::Read(address).write(letter);
        Ok(send(self.0.get(), letter)?)
    }

    /// Something that has come, or `None` if there is nothing yet.
    pub fn take<'a>(&self, letter: &'a mut Letter) -> Result<Option<Data<'a>>, Failure> {
        match receive(self.0.get(), letter, NOW) {
            Ok(_) => Data::read(letter).map(Some).ok_or(Failure::Refused),
            Err(Error::TIMED_OUT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_understood_at_the_other_side() {
        let setup = Setup::new(0x21, 9, 0x200, 1, 64);
        let sent = [7; MOST_SENT];
        for request in [
            Request::Describe,
            Request::Control(setup, &[]),
            Request::Control(setup, &sent),
            Request::Read(0x81),
            Request::Lend(Handle(3), 32),
            Request::GiveBack(63),
            Request::Move(Part { address: 0x82, loan: 7, offset: 0x1234_5678, len: 0x9abc_def0 }),
            Request::StartAgain,
        ] {
            let mut letter = Letter::EMPTY;
            request.write(&mut letter);
            assert_eq!(Request::read(&letter), Some(request));
            letter.count += 1;
            assert_eq!(Request::read(&letter), None, "nobody wants that object");
        }
        for wrong in [
            &[][..],
            &[0],
            &[1, 1],
            &[2, 1, 2, 3, 4, 5, 6, 7],
            &[2; 74],
            &[3],
            &[3, 1, 1],
            &[4, 1],
            &[5],
            &[5, 1, 1],
            &[6; 10],
            &[6; 12],
            &[7, 1],
            &[8],
        ] {
            let mut letter = Letter::EMPTY;
            letter.write(wrong, &[]);
            assert_eq!(Request::read(&letter), None, "{wrong:?}");
        }
    }

    #[test]
    fn an_answer_is_understood_at_the_other_side() {
        for answer in [
            Answer::Done(&[]),
            Answer::Done(&[1; MOST_ASKED]),
            Answer::Failed(Fault::Unable),
            Answer::Failed(Fault::Silent),
            Answer::Failed(Fault::Broken),
            Answer::Refused,
        ] {
            let mut letter = Letter::EMPTY;
            answer.write(&mut letter, &[]);
            assert_eq!(Answer::read(letter.bytes()), Some(answer));
            let data = Data { address: 0x83, answer };
            data.write(&mut letter);
            assert_eq!(Data::read(&letter), Some(data));
        }
        for wrong in [&[][..], &[1], &[1, 0], &[1, 4], &[2, 0], &[3]] {
            assert_eq!(Answer::read(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn a_description_is_understood_at_the_other_side() {
        let identity =
            Identity { connection: Connection::Usb, vendor: 0x0627, model: 0xfffe, class: 0x03_0101 };
        let endpoint = |address, kind| Endpoint { address, kind, max_packet: 1024 };
        let kinds = [Kind::BulkOut, Kind::BulkIn, Kind::InterruptOut, Kind::InterruptIn];
        for count in 0..=MOST_ENDPOINTS {
            let endpoints = core::array::from_fn(|index| {
                (index < count).then(|| endpoint(index as u8 + 1, kinds[index % kinds.len()]))
            });
            let description = Description { identity, number: 3, endpoints };
            let mut bytes = [0; Description::MOST];
            let len = description.write(&mut bytes);
            assert_eq!(Description::read(&bytes[..len]), Some(description));
            assert_eq!(Description::read(&bytes[..len - 1]), None);
        }
    }

    #[test]
    fn a_driver_only_can_ask_its_interface() {
        const NUMBER: u8 = 2;
        let is_allowed = |kind, request, index, len| {
            super::is_allowed(Setup::new(kind, request, 0x200, index, len), NUMBER)
        };
        // Those that a keyboard needs, and to look at what it says about itself.
        assert!(is_allowed(0x21, 0x09, 2, 1) && is_allowed(0xa1, 0x01, 2, 8) && is_allowed(0x81, 6, 2, 100));
        // Some classes have their parts in the upper byte.
        assert!(is_allowed(0x21, 0x09, 0x0502, 1));
        assert!(!is_allowed(0x21, 0x09, 3, 1), "it is another one");
        assert!(!is_allowed(0x81, 6, 0x0200, 100));
        assert!(!is_allowed(0x20, 0x09, 2, 1) && !is_allowed(0x80, 6, 2, 18), "that is the device");
        assert!(!is_allowed(0x22, 0x09, 2, 1) && !is_allowed(0x02, 1, 2, 0), "that is an endpoint");
        assert!(!is_allowed(0x01, 0x0b, 2, 0), "that one changes the endpoints");
        assert!(!is_allowed(0x41, 1, 2, 0) && !is_allowed(0xc1, 1, 2, 8), "nobody knows what it does");
        let most = MOST_ASKED as u16;
        assert!(is_allowed(0xa1, 1, 2, most) && !is_allowed(0xa1, 1, 2, most + 1), "it would not fit");
    }
}
