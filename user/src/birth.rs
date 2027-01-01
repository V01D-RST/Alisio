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

//! What a program finds in its channel when it starts.
//!
//! The first program gets it from the kernel: see `alisio_abi::program`. The others, from whoever
//! starts them, and it is a message with the number of CPUs and the length of the archive, and then a
//! [`Name`] for each handle after its process and its space. What does not come there does not exist for that
//! program.

use alisio_abi::boot::BootPartition;
use alisio_abi::program::*;

use crate::log::{self, Destination};
use crate::messages::receive;
use crate::names::Name;
use crate::objects::{Owned, copy};

/// The name of the [`doors`](crate::doors) to the service that writes the log.
pub const LOG_SERVICE: Name = Name::new("log");
/// The name of what is needed to write in the log of the kernel.
pub const MACHINE: Name = Name::new("machine");
/// The name of an event for the service of the log: there is something new in that of the kernel, and it is not
/// that service who wrote it.
pub const NEWS: Name = Name::new("news");
/// The name of the [`devices`](crate::devices) that it has to drive.
pub const DEVICE: Name = Name::new("device");
/// The name of the file with all the programs, for those that can start others.
pub const ARCHIVE: Name = Name::new("archive");

/// The size of a number in a message.
const NUMBER: usize = size_of::<u64>();

/// What every program has.
#[derive(Clone, Copy, Debug)]
pub struct Own {
    pub process: Handle,
    pub space: Handle,
    /// How many CPUs there are.
    pub cpus: u64,
    /// The programs that this one can start, and how long that is.
    pub archive: Option<(Handle, u64)>,
    given: [(Name, Handle); Given::MAX],
}

impl Own {
    /// What it has been given with that name.
    pub fn find(&self, name: Name) -> Option<Handle> {
        self.given.iter().find(|(its_name, _)| *its_name == name).map(|(_, handle)| *handle)
    }

    fn read(letter: &Letter) -> Option<Self> {
        let (&[process, space], rest) = letter.handles().split_first_chunk()?;
        let (numbers, names) = letter.bytes().split_first_chunk::<{ 2 * NUMBER }>()?;
        let [cpus, len] = read_numbers::<2>(numbers)?;
        let (names, []) = names.as_chunks::<{ Name::SIZE }>() else { return None };
        if names.len() != rest.len() {
            return None;
        }
        let mut given = [(Name::default(), Handle(0)); Given::MAX];
        for ((place, name), handle) in given.iter_mut().zip(names).zip(rest) {
            *place = (Name::read(name)?, *handle);
        }
        let own = Self { process, space, cpus, archive: None, given };
        Some(Self { archive: own.find(ARCHIVE).map(|archive| (archive, len)), ..own })
    }
}

fn read_numbers<const N: usize>(bytes: &[u8]) -> Option<[u64; N]> {
    let (numbers, []) = bytes.as_chunks::<NUMBER>() else { return None };
    Some(<[_; N]>::try_from(numbers).ok()?.map(u64::from_le_bytes))
}

/// What the first program has.
#[derive(Clone, Copy, Debug)]
pub struct First {
    pub own: Own,
    /// See [`LOG`].
    pub machine: Handle,
    /// From which partition the computer started: see [`crate::manager::boot`].
    pub boot: BootPartition,
}

impl First {
    fn read(letter: &Letter) -> Option<Self> {
        let (&[process, space, machine], rest) = letter.handles().split_first_chunk()?;
        let [cpus, len, partition @ ..] = read_numbers::<7>(letter.bytes())?;
        let boot = BootPartition::from_numbers(partition)?;
        let archive = rest.first().map(|archive| (*archive, len));
        let given = [(Name::default(), Handle(0)); Given::MAX];
        Some(Self { own: Own { process, space, cpus, archive, given }, machine, boot })
    }
}

/// The first thing that a program does. If it can use the log, from here on it does.
pub fn receive_own(channel: Handle) -> Result<Own, Error> {
    let own = Own::read(&receive_first_letter(channel)?).ok_or(Error::BAD_ARGUMENT)?;
    if let Some(door) = own.find(LOG_SERVICE) {
        log::write_to(Destination::Service(door));
    }
    Ok(own)
}

/// The same, for the first program, whose name is for the log.
pub fn receive_first(channel: Handle, name: &'static Name) -> Result<First, Error> {
    let first = First::read(&receive_first_letter(channel)?).ok_or(Error::BAD_ARGUMENT)?;
    log::write_to(Destination::Machine(first.machine, name));
    Ok(first)
}

fn receive_first_letter(channel: Handle) -> Result<Letter, Error> {
    let mut letter = Letter::EMPTY;
    receive(channel, &mut letter, NOW)?;
    Ok(letter)
}

/// What to give to a program that starts, besides what every one has.
#[derive(Debug, Default)]
pub struct Given {
    all: [Option<(Name, Owned)>; Self::MAX],
    count: usize,
    len_of_archive: u64,
}

impl Given {
    pub const MAX: usize = Letter::MAX_HANDLES - 2;

    /// There must be room for it.
    pub fn add(&mut self, name: Name, handle: Owned) {
        self.all[self.count] = Some((name, handle));
        self.count += 1;
    }

    /// The program will be able to start others, those of the archive that this one has.
    pub fn add_archive(&mut self, (memory, len): (Handle, u64)) -> Result<(), Error> {
        let rights = Rights::READ.and(Rights::COPY).and(Rights::SEND);
        self.add(ARCHIVE, Owned::new(copy(memory, rights)?));
        self.len_of_archive = len;
        Ok(())
    }

    /// Writes the message for the program. All of it still is of this one.
    pub fn write(&self, letter: &mut Letter, [process, space]: [Handle; 2], cpus: u64) {
        let all = self.all.iter().flatten().map(|(name, handle)| (*name, handle.get()));
        write(letter, [process, space], [cpus, self.len_of_archive], all);
    }

    /// The message was sent.
    pub fn release(self) {
        self.all.into_iter().flatten().for_each(|(_, handle)| _ = handle.release());
    }
}

fn write(
    letter: &mut Letter,
    own: [Handle; 2],
    numbers: [u64; 2],
    given: impl Iterator<Item = (Name, Handle)>,
) {
    letter.write(numbers.map(u64::to_le_bytes).as_flattened(), &own);
    for (name, handle) in given {
        let (len, count) = (letter.len as usize, letter.count as usize);
        letter.bytes[len..len + Name::SIZE].copy_from_slice(name.bytes());
        letter.handles[count] = handle;
        letter.len += Name::SIZE as u32;
        letter.count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: [Handle; 2] = [Handle(11), Handle(13)];
    const DISK: Name = Name::new("disk");

    fn letter(given: &[(Name, Handle)]) -> Letter {
        let mut letter = Letter::EMPTY;
        write(&mut letter, OWN, [4, 1000], given.iter().copied());
        letter
    }

    #[test]
    fn a_program_finds_what_it_was_given_and_nothing_else() {
        let own = Own::read(&letter(&[(LOG_SERVICE, Handle(5)), (DISK, Handle(7))])).expect("it is right");
        assert_eq!((own.process, own.space, own.cpus), (Handle(11), Handle(13), 4));
        assert_eq!(own.find(DISK), Some(Handle(7)));
        assert_eq!(own.find(LOG_SERVICE), Some(Handle(5)));
        assert_eq!((own.find(MACHINE), own.archive), (None, None));
        let own = Own::read(&letter(&[(DISK, Handle(7)), (ARCHIVE, Handle(9))])).expect("it is right");
        assert_eq!(own.archive, Some((Handle(9), 1000)));
    }

    #[test]
    fn everything_that_can_be_given_fits() {
        let names: [String; Given::MAX] = core::array::from_fn(|index| format!("name-{index}"));
        let given: Vec<_> = names.iter().zip(100..).map(|(name, n)| (Name::new(name), Handle(n))).collect();
        let own = Own::read(&letter(&given)).expect("it is right");
        for (name, handle) in given {
            assert_eq!(own.find(name), Some(handle));
        }
    }

    #[test]
    fn a_message_that_is_something_else_is_refused() {
        let with = |change: fn(&mut Letter)| {
            let mut letter = letter(&[(DISK, Handle(7))]);
            change(&mut letter);
            Own::read(&letter).is_some()
        };
        assert!(with(|_| ()));
        assert!(!with(|letter| letter.count = 1));
        assert!(!with(|letter| letter.count = 2), "a name without a handle");
        assert!(!with(|letter| letter.count = 4), "a handle without a name");
        assert!(!with(|letter| letter.len -= 1));
        assert!(!with(|letter| letter.len = 0));
        assert!(!with(|letter| (letter.len, letter.count) = (NUMBER as u32, 2)));
        assert!(!with(|letter| letter.bytes[2 * NUMBER] = b' '));
    }

    #[test]
    fn the_first_program_understands_the_kernel() {
        let mut letter = Letter::EMPTY;
        let boot = BootPartition::new(1, [7; 16], 2048, 100);
        let numbers = [&[4, 1000][..], &boot.to_numbers()].concat();
        let numbers: Vec<_> = numbers.into_iter().flat_map(u64::to_le_bytes).collect();
        letter.write(&numbers, &[1, 3, 5, 7].map(Handle));
        let first = First::read(&letter).expect("it is right");
        assert_eq!((first.own.process, first.own.space, first.own.cpus), (Handle(1), Handle(3), 4));
        assert_eq!((first.machine, first.own.archive), (Handle(5), Some((Handle(7), 1000))));
        assert_eq!(first.boot, boot);
        letter.write(&numbers, &[1, 3, 5].map(Handle));
        assert_eq!(First::read(&letter).expect("it is right").own.archive, None);
        letter.write(&numbers, &[1, 3].map(Handle));
        assert!(First::read(&letter).is_none());
        letter.write(&numbers[8..], &[1, 3, 5].map(Handle));
        assert!(First::read(&letter).is_none());
    }
}
