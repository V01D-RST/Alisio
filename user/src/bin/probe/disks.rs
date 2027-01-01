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

//! What a program can do with each door of a partition, with the true drivers behind them: see
//! `system::storage::door`. This one drives the disk as far as `init` knows, and starts the true driver, so it is
//! who gets both doors.

use core::sync::atomic::{AtomicU8, Ordering};

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{DEVICE, Given, LOG_SERVICE, Own, receive_own};
use system::devices::Which;
use system::log;
use system::manager::requests::{self, INIT, Init, Program, Request as ToInit, State};
use system::manager::table::Entry;
use system::messages::{ask, create_channel, receive, send};
use system::names::Name;
use system::objects::{Owned, create_memory, map};
use system::programs::{Child, Limits, start_one};
use system::storage::SECTOR;
use system::storage::door::{Failure, Fault, MOST_AT_ONCE, Piece, Request, Volume};
use system::storage::gpt::Partition;
use system::usb::loans::MOST_OF_ONE;
use system::waits::*;

use crate::services::{self, once};
use crate::team::{MS, sleep, soon};

/// Starts the driver of a USB disk, and uses its partition.
pub const USES_A_DISK: u64 = CHILDREN + 56;
/// Is there until that one has done all.
pub const WAITS_FOR_THE_OWNER: u64 = CHILDREN + 57;

const OWNER: Name = Name::new("owner");

pub const TABLE: &[Entry] = &[
    Entry { asks_init: true, ..once(Name::new("patient"), WAITS_FOR_THE_OWNER, &[LOG_SERVICE]) },
    Entry {
        finds_devices: true,
        drives: Some(Which::Class(0x0c_0330)),
        ..Entry::service(Name::new("usb"), "usb", &[LOG_SERVICE])
    },
    Entry {
        drives: Some(Which::Interface(0x08_0650)),
        starts_programs: true,
        limits: Limits { memory: 16 << 20, threads: 10 },
        ..once(OWNER, USES_A_DISK, &[LOG_SERVICE])
    },
    services::LOG,
];

const PAGE: u64 = 4096;
/// Two pages for each door, and nothing else in this program uses these addresses.
const SHARED: u64 = 0x5_0000_0000;
const PAGES: usize = 2;
const LENT: usize = PAGES * PAGE as usize;
const REFUSED: Failure = Failure::Disk(Fault::Refused);
/// No sector of the partition is full of this.
const PATTERN: u8 = 0xa5;

/// A door, and what this has lent through it.
struct User {
    volume: Volume,
    loan: u8,
    lent: &'static [AtomicU8],
}

impl User {
    fn new(own: &Own, door: &Owned, number: u64) -> Self {
        let volume = Volume::behind(door.get()).expect("it is there");
        let memory = create_memory(LENT as u64).map(Owned::new).expect("there is room");
        let address = SHARED + number * LENT as u64;
        let rights = Rights::READ.and(Rights::WRITE);
        map(own.space, address, memory.get(), 0, LENT as u64, rights).expect("there is nothing there");
        // SAFETY: it is there, with zeros, and nothing takes it away.
        let lent = unsafe { core::slice::from_raw_parts(address as *const AtomicU8, LENT) };
        let loan = volume.lend(memory.get(), PAGES).expect("there is room for it");
        Self { volume, loan, lent }
    }

    fn piece(&self, first: u64, count: u32) -> Piece {
        Piece { first, count, loan: self.loan, offset: 0 }
    }

    fn fill(&self) {
        self.lent.iter().for_each(|byte| byte.store(PATTERN, Ordering::Relaxed));
    }

    fn is_full_of_that(&self) -> bool {
        self.lent[..SECTOR].iter().all(|byte| byte.load(Ordering::Relaxed) == PATTERN)
    }

    /// Whether they have the same in the first sector.
    fn has_what(&self, other: &Self) -> bool {
        let pairs = self.lent[..SECTOR].iter().zip(other.lent);
        pairs.into_iter().all(|(a, b)| a.load(Ordering::Relaxed) == b.load(Ordering::Relaxed))
    }
}

pub fn use_a_disk(channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    let (_driver, partition, doors) = start_the_driver(&own);
    let [reader, writer] = [0, 1].map(|n| User::new(&own, &doors[n], n as u64));
    for (user, can_write) in [(&reader, false), (&writer, true)] {
        let what = user.volume.describe().expect("it is there");
        assert_eq!((what.partition, what.can_write), (partition, can_write));
    }
    write_where_it_cannot(&reader, &writer, &partition);
    leave_the_partition(&writer, &partition);
    use_what_others_lent(&reader, &writer);
    ask_for_nonsense(&reader);
    lend_everything(&doors[0], &writer);
    // Both work after all that.
    for user in [&reader, &writer] {
        assert_eq!(user.volume.read(user.piece(0, 1)), Ok(()));
    }
    assert!(reader.has_what(&writer));
}

pub fn wait_for_the_owner(channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    let init = Init::new(own.find(INIT).expect("it is in the table"));
    let limit = soon();
    let is_done = |program: Program| (program.name, program.starts, program.state) == (OWNER, 1, State::Over);
    while !init.programs().any(is_done) {
        assert!(now() < limit, "the owner does nothing");
        sleep(10 * MS);
    }
    assert_eq!(init.ask(ToInit::Restart), Ok(requests::Answer::Done));
}

/// This is `init` for that driver.
fn start_the_driver(own: &Own) -> (Child, Partition, [Owned; 2]) {
    let [its_side, side] = create_channel().expect("there is memory").map(Owned::new);
    let mut given = Given::default();
    given.add(INIT, its_side);
    // From here on it is not of this one. It writes in the log as the tests do, without a door.
    given.add(DEVICE, Owned::new(own.find(DEVICE).expect("it is in the table")));
    let limits = Limits { memory: 4 << 20, threads: 4 };
    let child = start_one(own, "usb-storage", 0, limits, given).expect("it is in the archive");
    let mut found = None;
    loop {
        let mut letter = Letter::EMPTY;
        wait_for(ConditionKind::MESSAGE, side.get(), soon()).expect("it says what it finds");
        receive(side.get(), &mut letter, NOW).expect("there is one");
        match ToInit::read(&letter) {
            Some(ToInit::FoundPartition(partition, doors)) => {
                found = Some((partition, doors.map(Owned::new)));
            }
            Some(ToInit::AllIsFound) => break,
            other => panic!("it says {other:?}"),
        }
    }
    let (partition, doors) = found.expect("this disk has one");
    (child, partition, doors)
}

fn write_where_it_cannot(reader: &User, writer: &User, partition: &Partition) {
    // The start of the volume, some place in the middle, and the end.
    for first in [0, 1, partition.count / 2, partition.count - 1] {
        assert_eq!(writer.volume.read(writer.piece(first, 1)), Ok(()));
        assert!(!writer.is_full_of_that(), "it has not read anything");
        reader.fill();
        assert_eq!(reader.volume.write(reader.piece(first, 1)), Err(REFUSED), "sector {first}");
        assert_eq!(reader.volume.sync(), Err(REFUSED));
        assert_eq!(reader.volume.read(reader.piece(first, 1)), Ok(()));
        assert!(reader.has_what(writer), "the sector {first} has changed");
        // The same through the other door does what it says, but there is nothing new in it.
        assert_eq!(writer.volume.write(writer.piece(first, 1)), Ok(()));
        assert_eq!(writer.volume.sync(), Ok(()));
    }
    log!("self-test: nobody writes through a door that is only for reading");
}

/// All of these would write somewhere else, or read somebody else's memory.
fn leave_the_partition(writer: &User, partition: &Partition) {
    let (count, piece) = (partition.count, writer.piece(0, 1));
    writer.fill();
    for (piece, why) in [
        (Piece { first: count, ..piece }, "the sector after the last one"),
        (Piece { first: count - 1, count: 2, ..piece }, "one inside and one outside"),
        (Piece { first: 0u64.wrapping_sub(partition.start), ..piece }, "the first one of the disk"),
        (Piece { first: u64::MAX, ..piece }, "the last number that there is"),
        (Piece { offset: LENT as u32, ..piece }, "what is after the loan"),
        (Piece { offset: LENT as u32 - 1, ..piece }, "a part of what is after the loan"),
        (Piece { count: (LENT / SECTOR) as u32 + 1, ..piece }, "more than the loan"),
        (Piece { count: (MOST_AT_ONCE / SECTOR) as u32 + 1, ..piece }, "more than what is allowed"),
        (Piece { count: u32::MAX, ..piece }, "all"),
        (Piece { loan: writer.loan.wrapping_add(1), ..piece }, "a loan that nobody has made"),
    ] {
        assert_eq!(writer.volume.write(piece), Err(REFUSED), "{why}");
        assert_eq!(writer.volume.read(piece), Err(REFUSED), "{why}");
    }
    log!("self-test: nobody goes out of a partition");
}

fn use_what_others_lent(reader: &User, writer: &User) {
    for (user, other) in [(reader, writer), (writer, reader)] {
        let piece = Piece { loan: other.loan, ..user.piece(0, 1) };
        assert_eq!(user.volume.read(piece), Err(REFUSED));
        assert_eq!(user.volume.write(piece), Err(REFUSED));
        assert_eq!(user.volume.give_back(other.loan), Err(REFUSED));
    }
}

/// The kinds of requests with other lengths, and things that nobody wants.
fn ask_for_nonsense(reader: &User) {
    let mut letter = Letter::EMPTY;
    for round in 0..200 {
        let event = create_event(0).map(Owned::new).expect("it fits");
        let bytes: &[u8] =
            [&[][..], &[0], &[1; 2], &[2], &[3], &[4; 17], &[5; 19], &[6; 2], &[9; 80]][round % 9];
        letter.write(bytes, &[event.get()][..round % 2]);
        assert_eq!(ask(reader.volume.channel(), &mut letter, soon()), Ok(()), "round {round}");
        assert_eq!(letter.bytes(), [Fault::Refused as u8], "round {round}");
        if round % 2 == 1 {
            // It went with the letter.
            event.release();
        }
    }
    let not_a_memory = create_event(0).map(Owned::new).expect("it fits");
    letter.write(&[2, 1], &[not_a_memory.get()]);
    assert_eq!(ask(reader.volume.channel(), &mut letter, soon()), Ok(()));
    assert_eq!(letter.bytes(), [Fault::Refused as u8]);
    not_a_memory.release();
    let small = create_memory(PAGE).map(Owned::new).expect("there is room");
    assert_eq!(reader.volume.lend(small.get(), PAGES), Err(REFUSED));
    let result = reader.volume.ask(Request::GiveBack(u8::MAX), &mut letter);
    assert_eq!(result.map(<[u8]>::len), Err(REFUSED));
}

/// What a client had lent when it goes is there again for the next one, also if the driver is so busy with somebody
/// else that it sees the next one before it knows that the other has gone.
fn lend_everything(door: &Owned, other: &User) {
    let memory = create_memory(PAGE).map(Owned::new).expect("there is room");
    let mut letter = Letter::EMPTY;
    Request::Read(other.piece(0, (LENT / SECTOR) as u32)).write(&mut letter);
    for round in 0..20 {
        let volume = Volume::behind(door.get()).expect("there is room for another one");
        // The program has one for itself, and two are of others.
        for _ in 0..MOST_OF_ONE - 3 {
            assert!(volume.lend(memory.get(), 1).is_ok(), "round {round}");
        }
        assert_eq!(volume.lend(memory.get(), 1), Err(REFUSED), "round {round}");
        // Nobody waits for what these say.
        (0..3).for_each(|_| send(other.volume.channel(), &letter).expect("there is room for them"));
    }
    log!("self-test: what a client leaves behind is for the next one");
}
