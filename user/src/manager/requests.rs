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

//! What some programs can ask `init` for: what is running, to end it, and to restart the computer
//! (docs/adr/0017). Others tell it which devices they find (docs/adr/0018), and which partitions (docs/adr/0019).
//!
//! Each one has a channel only for that. It is not a door, because there never will be another `init` behind it.

use core::fmt;

use alisio_abi::program::*;

use crate::devices::{Connection, Identity};
use crate::doors::Failure;
use crate::messages::{ask, send};
use crate::names::Name;
use crate::objects::Owned;
use crate::programs::Limits;
use crate::storage::gpt::{Guid, Partition};
use crate::waits::after;

/// The name of that channel.
pub const INIT: Name = Name::new("init");

/// One of these at a time, and its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// How is the program with that number, from 0 to the last one? See [`Program`].
    Program(u64),
    /// End that one, with all that it has started. If others need it, it starts again.
    End(Name),
    /// What is the device with that number, from 0 to the last one? See [`Device`].
    Device(u64),
    /// See [`Memory`].
    Memory,
    /// End all in order, and restart.
    Restart,
    /// There is another device, and this is the door for its driver. It is closed when the device is not there
    /// any more. If `init` does not want it, it closes the other side. Nobody waits for an answer.
    Found(Identity, Handle),
    /// The same for a partition of the disk that this program drives. There are two doors: with the second one,
    /// it can also be written.
    FoundPartition(Partition, [Handle; 2]),
    /// All that was there when this program started has been told. Nobody waits for an answer.
    AllIsFound,
}

/// Something that a program can drive, or use as if it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thing {
    Device(Identity),
    Partition(Partition),
}

impl fmt::Display for Thing {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Device(identity) => identity.fmt(f),
            Self::Partition(partition) => write!(f, "partition {}", partition.number),
        }
    }
}

/// One of those that `init` looks after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    pub name: Name,
    pub state: State,
    /// How many times it has started.
    pub starts: u64,
    /// What it has now, with all that it has started: in bytes, and in threads.
    pub memory: u64,
    pub threads: u64,
    pub limits: Limits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    /// It has been told to end, or has ended and something of it is still there.
    Ending,
    /// It will start again soon.
    Waiting,
    /// It will not start again, or it never started.
    Over,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub what: Thing,
    /// The program that drives it.
    pub driver: Option<Name>,
}

/// In bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub all: u64,
    pub free: u64,
    /// What the programs have, and what the kernel needs for them.
    pub programs: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Program(Program),
    Device(Device),
    Memory(Memory),
    Done,
    /// There is no such thing, or it cannot be done now.
    Refused,
}

/// Messages have a number that says what they are, and then up to these, or a name.
const MOST_NUMBERS: usize = 7;

/// Writes the number that says what it is, a name that can be empty, and what it needs.
fn write(letter: &mut Letter, kind: u8, name: Option<Name>, numbers: &[u64]) {
    letter.write(&[kind], &[]);
    let mut add = |bytes: &[u8]| {
        let len = letter.len as usize;
        letter.bytes[len..len + bytes.len()].copy_from_slice(bytes);
        letter.len += bytes.len() as u32;
    };
    match &name {
        Some(name) => add(name.bytes()),
        None => add(&[0; Name::SIZE]),
    }
    numbers.iter().for_each(|number| add(&number.to_le_bytes()));
}

/// What [`write`] has written, with a 0 in the place of each number that is not there.
fn read(letter: &Letter) -> Option<(u8, Option<Name>, [u64; MOST_NUMBERS])> {
    let (kind, rest) = letter.bytes().split_first()?;
    let (name, rest) = rest.split_first_chunk::<{ Name::SIZE }>()?;
    let name = if *name == [0; Name::SIZE] { None } else { Some(Name::read(name)?) };
    let (all, []) = rest.as_chunks() else { return None };
    let mut numbers = [0; MOST_NUMBERS];
    if all.len() > numbers.len() {
        return None;
    }
    numbers.iter_mut().zip(all).for_each(|(place, number)| *place = u64::from_le_bytes(*number));
    Some((*kind, name, numbers))
}

fn numbers_of(identity: Identity) -> [u64; 4] {
    let Identity { connection, vendor, model, class } = identity;
    [connection as u64, vendor.into(), model.into(), class.into()]
}

fn read_identity(&[connection, vendor, model, class]: &[u64; 4]) -> Option<Identity> {
    let connection = *[Connection::Pci, Connection::Usb].get(usize::try_from(connection).ok()?)?;
    Some(Identity {
        connection,
        vendor: vendor.try_into().ok()?,
        model: model.try_into().ok()?,
        class: class.try_into().ok()?,
    })
}

fn numbers_of_partition(partition: Partition) -> [u64; 7] {
    let Partition { number, kind, id, start, count } = partition;
    let [[a, b], [c, d]] = [kind, id].map(|guid| {
        let guid = u128::from_le_bytes(guid);
        [guid as u64, (guid >> 64) as u64]
    });
    [number.into(), start, count, a, b, c, d]
}

fn read_partition(&[number, start, count, a, b, c, d]: &[u64; 7]) -> Option<Partition> {
    let guid = |[low, high]: [u64; 2]| -> Guid { (u128::from(high) << 64 | u128::from(low)).to_le_bytes() };
    let [kind, id] = [[a, b], [c, d]].map(guid);
    Some(Partition { number: number.try_into().ok()?, kind, id, start, count })
}

impl Request {
    fn write(self, letter: &mut Letter) {
        match self {
            Self::Program(number) => write(letter, 1, None, &[number]),
            Self::End(name) => write(letter, 2, Some(name), &[]),
            Self::Device(number) => write(letter, 3, None, &[number]),
            Self::Memory => write(letter, 4, None, &[]),
            Self::Restart => write(letter, 5, None, &[]),
            Self::Found(identity, door) => {
                write(letter, 6, None, &numbers_of(identity));
                (letter.handles[0], letter.count) = (door, 1);
            }
            Self::FoundPartition(partition, doors) => {
                write(letter, 7, None, &numbers_of_partition(partition));
                letter.handles[..2].copy_from_slice(&doors);
                letter.count = 2;
            }
            Self::AllIsFound => write(letter, 8, None, &[]),
        }
    }

    pub fn read(letter: &Letter) -> Option<Self> {
        Some(match (read(letter)?, letter.handles()) {
            ((1, None, [number, ..]), []) => Self::Program(number),
            ((2, Some(name), _), []) => Self::End(name),
            ((3, None, [number, ..]), []) => Self::Device(number),
            ((4, None, _), []) => Self::Memory,
            ((5, None, _), []) => Self::Restart,
            ((6, None, [a, b, c, d, ..]), [door]) => Self::Found(read_identity(&[a, b, c, d])?, *door),
            ((7, None, numbers), &[reads, writes]) => {
                Self::FoundPartition(read_partition(&numbers)?, [reads, writes])
            }
            ((8, None, _), []) => Self::AllIsFound,
            _ => return None,
        })
    }
}

impl Answer {
    pub fn write(self, letter: &mut Letter) {
        match self {
            Self::Done => write(letter, 0, None, &[]),
            Self::Program(Program { name, state, starts, memory, threads, limits }) => {
                let numbers = [state as u64, starts, memory, threads, limits.memory, limits.threads];
                write(letter, 1, Some(name), &numbers);
            }
            Self::Device(Device { what: Thing::Device(identity), driver }) => {
                write(letter, 2, driver, &numbers_of(identity));
            }
            Self::Device(Device { what: Thing::Partition(partition), driver }) => {
                write(letter, 5, driver, &numbers_of_partition(partition));
            }
            Self::Memory(Memory { all, free, programs }) => write(letter, 3, None, &[all, free, programs]),
            Self::Refused => write(letter, 4, None, &[]),
        }
    }

    fn read(letter: &Letter) -> Option<Self> {
        Some(match read(letter)? {
            (0, ..) => Self::Done,
            (1, Some(name), [state, starts, memory, threads, limit, most_threads, _]) => {
                let states = [State::Running, State::Ending, State::Waiting, State::Over];
                let state = *states.get(state as usize)?;
                let limits = Limits { memory: limit, threads: most_threads };
                Self::Program(Program { name, state, starts, memory, threads, limits })
            }
            (2, driver, [a, b, c, d, ..]) => {
                Self::Device(Device { what: Thing::Device(read_identity(&[a, b, c, d])?), driver })
            }
            (5, driver, numbers) => {
                Self::Device(Device { what: Thing::Partition(read_partition(&numbers)?), driver })
            }
            (3, _, [all, free, programs, ..]) => Self::Memory(Memory { all, free, programs }),
            (4, ..) => Self::Refused,
            _ => return None,
        })
    }
}

/// `init`, for a program that can ask it.
#[derive(Clone, Copy, Debug)]
pub struct Init(Handle);

impl Init {
    /// `channel` is what the program has got with the name [`INIT`].
    pub fn new(channel: Handle) -> Self {
        Self(channel)
    }

    pub fn ask(&self, request: Request) -> Result<Answer, Failure> {
        /// It never waits for others.
        const LONGEST_WAIT: u64 = 10_000_000_000;
        let mut letter = Letter::EMPTY;
        request.write(&mut letter);
        ask(self.0, &mut letter, after(LONGEST_WAIT)).map_err(Failure::Kernel)?;
        Answer::read(&letter).filter(|_| letter.handles().is_empty()).ok_or(Failure::Refused)
    }

    /// See [`Request::Found`].
    pub fn tell_of(&self, identity: Identity, door: Owned) -> Result<(), Error> {
        let mut letter = Letter::EMPTY;
        Request::Found(identity, door.get()).write(&mut letter);
        send(self.0, &letter)?;
        door.release();
        Ok(())
    }

    /// See [`Request::FoundPartition`].
    pub fn tell_of_partition(&self, partition: Partition, reads: Owned, writes: Owned) -> Result<(), Error> {
        let mut letter = Letter::EMPTY;
        Request::FoundPartition(partition, [reads.get(), writes.get()]).write(&mut letter);
        send(self.0, &letter)?;
        [reads, writes].into_iter().for_each(|door| _ = door.release());
        Ok(())
    }

    /// See [`Request::AllIsFound`].
    pub fn say_that_all_is_found(&self) -> Result<(), Error> {
        let mut letter = Letter::EMPTY;
        Request::AllIsFound.write(&mut letter);
        send(self.0, &letter)
    }

    /// All those that it looks after, in the order of its table.
    pub fn programs(&self) -> impl Iterator<Item = Program> {
        (0..).map_while(|number| match self.ask(Request::Program(number)) {
            Ok(Answer::Program(program)) => Some(program),
            _ => None,
        })
    }

    pub fn devices(&self) -> impl Iterator<Item = Device> {
        (0..).map_while(|number| match self.ask(Request::Device(number)) {
            Ok(Answer::Device(device)) => Some(device),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: Name = Name::new("keyboard");
    const PARTITION: Partition = Partition {
        number: 7,
        kind: *b"0123456789abcdef",
        id: *b"ABCDEFGHIJKLMNOP",
        start: 1 << 40 | 1,
        count: 1 << 50 | 2,
    };

    fn letter(write: impl FnOnce(&mut Letter)) -> Letter {
        let mut letter = Letter::EMPTY;
        write(&mut letter);
        letter
    }

    #[test]
    fn a_request_is_understood_at_the_other_side() {
        let identity =
            Identity { connection: Connection::Usb, vendor: 0xffff, model: 0x1234, class: 3 << 16 };
        for request in [
            Request::Program(7),
            Request::End(NAME),
            Request::Device(!0),
            Request::Memory,
            Request::Restart,
            Request::Found(identity, Handle(7)),
            Request::FoundPartition(PARTITION, [Handle(7), Handle(9)]),
            Request::AllIsFound,
        ] {
            assert_eq!(Request::read(&letter(|letter| request.write(letter))), Some(request));
        }
    }

    #[test]
    fn an_answer_is_understood_at_the_other_side() {
        let limits = Limits { memory: 4 << 20, threads: 5 };
        let program = |state| {
            Answer::Program(Program { name: NAME, state, starts: 2, memory: 1 << 40, threads: 3, limits })
        };
        let device = |connection, driver| {
            let identity = Identity { connection, vendor: 0xffff, model: 0x1234, class: 0x0c_0330 };
            Answer::Device(Device { what: Thing::Device(identity), driver })
        };
        let partition = |driver| Answer::Device(Device { what: Thing::Partition(PARTITION), driver });
        for answer in [
            Answer::Done,
            Answer::Refused,
            program(State::Running),
            program(State::Ending),
            program(State::Waiting),
            program(State::Over),
            device(Connection::Pci, None),
            device(Connection::Usb, Some(NAME)),
            partition(None),
            partition(Some(NAME)),
            Answer::Memory(Memory { all: 9, free: 5, programs: 1 }),
        ] {
            assert_eq!(Answer::read(&letter(|letter| answer.write(letter))), Some(answer));
        }
    }

    #[test]
    fn what_nobody_should_send_is_refused() {
        let with = |change: fn(&mut Letter)| {
            let mut letter = letter(|letter| Request::End(NAME).write(letter));
            change(&mut letter);
            Request::read(&letter).is_some()
        };
        assert!(with(|_| ()));
        assert!(!with(|letter| letter.count = 1), "nobody wants that object");
        assert!(!with(|letter| letter.len = 0));
        assert!(!with(|letter| letter.len -= 1));
        assert!(!with(|letter| letter.len += 1));
        assert!(!with(|letter| letter.len = Letter::MAX_LEN as u32));
        assert!(!with(|letter| letter.bytes[0] = 0) && !with(|letter| letter.bytes[0] = 9));
        assert!(!with(|letter| letter.bytes[0] = 5), "that has no name");
        assert!(!with(|letter| letter.bytes[1] = b' '));
        assert!(!with(|letter| letter.bytes[1..].fill(0)), "whom?");
        let found = |kind, numbers: &[u64], handles: &[Handle]| {
            let mut letter = letter(|letter| write(letter, kind, None, numbers));
            letter.handles[..handles.len()].copy_from_slice(handles);
            letter.count = handles.len() as u32;
            Request::read(&letter).is_some()
        };
        assert!(found(6, &[1, 2, 3, 4], &[Handle(5)]));
        assert!(!found(6, &[1, 2, 3, 4], &[]) && !found(6, &[1, 2, 3, 4], &[Handle(5), Handle(7)]));
        assert!(!found(6, &[2, 2, 3, 4], &[Handle(5)]) && !found(6, &[1, 1 << 16, 3, 4], &[Handle(5)]));
        let two = [Handle(5), Handle(7)];
        assert!(found(7, &[1; 7], &two) && !found(7, &[1; 7], &two[..1]) && !found(7, &[1 << 32; 7], &two));
        assert!(found(8, &[], &[]) && !found(8, &[], &two[..1]));
        let strange = letter(|letter| write(letter, 1, Some(NAME), &[4]));
        assert_eq!(Answer::read(&strange), None, "there is no such state");
        let long = letter(|letter| write(letter, 1, None, &[4; MOST_NUMBERS + 1]));
        assert_eq!(Request::read(&long), None, "nothing has that many numbers");
    }
}
