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

//! What `usb-storage` does: tells `init` what partitions there are in a disk, and does what is asked for through
//! their doors.
//!
//! The data does not go through this program: the memory of a client is lent to the controller as it is.

use core::fmt;
use core::sync::atomic::AtomicU32;

use alisio_abi::program::*;

use super::bulk_only::{OWN_PAGES, Wire};
use super::disk::{self, Disk};
use super::door::{Answer, Description, Fault, Request, write_answer};
use super::gpt::{self, MOST_PARTITIONS, Partition, Partitions};
use super::{Place, SECTOR, Way};
use crate::birth::Own;
use crate::log;
use crate::manager::requests::{INIT, Init};
use crate::messages::create_channel;
use crate::names::Name;
use crate::objects::{Owned, create_memory, map};
use crate::server::{Connection, Event, MAX_DOORS, Origin, Server, answer_with};
use crate::usb::blocks::Setup;
use crate::usb::contexts::Kind;
use crate::usb::door::{Failure, Interface, Part};
use crate::usb::loans::MOST_OF_ONE;
use crate::usb::memory::{PAGE, Shared};
use crate::waits::{after, now, on, wait_any};

/// Nothing else in that program uses these addresses.
const SHARED: u64 = 0x1_0000_0000;
const OWN_SIZE: usize = OWN_PAGES * PAGE;

/// Why the program ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Usb(Failure),
    Kernel(Error),
    /// It says that it is a disk, but it has no way to give data and take it.
    HasNoEndpoints,
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self::Usb(failure)
    }
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Self::Kernel(error)
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Usb(failure) => write!(f, "{failure:?}"),
            Self::Kernel(error) => write!(f, "the kernel says {error:?}"),
            Self::HasNoEndpoints => write!(f, "it has no way to move data"),
        }
    }
}

/// The disk, through `usb`.
struct Stick {
    interface: Interface,
    number: u8,
    /// Where data comes from, and where it goes to.
    endpoints: [u8; 2],
    own: &'static [AtomicU32],
    own_loan: u8,
}

/// Only `usb` knows where that memory is for the controller.
const NOWHERE: [u64; OWN_PAGES] = [0; _];

impl Wire for Stick {
    fn transfer(&self, way: Way, place: Place) -> Result<usize, Failure> {
        let address = self.endpoints[way as usize];
        let Place { loan, offset, len } = place;
        self.interface.transfer(Part { address, loan, offset, len })
    }

    fn reset(&self) -> Result<(), Failure> {
        // BOT, sections 3.1 and 5.3.4.
        const TO_INTERFACE: u8 = 0x21;
        const RESET: u8 = 0xff;
        let setup = Setup::new(TO_INTERFACE, RESET, 0, self.number.into(), 0);
        let result = self.interface.control(setup, &[], &mut { Letter::EMPTY }).map(drop);
        if let Err(Failure::Gone | Failure::Kernel(_)) = result {
            return result;
        }
        // Even if it does not know how to do that, this helps.
        self.interface.start_again()?;
        result
    }

    fn own(&self) -> Shared<'_> {
        Shared::new(self.own, &NOWHERE)
    }

    fn own_loan(&self) -> u8 {
        self.own_loan
    }

    fn now(&self) -> u64 {
        now()
    }

    fn rest(&self, nanoseconds: u64) {
        _ = wait_any(&[], after(nanoseconds));
    }
}

fn open(own: &Own) -> Result<Stick, Problem> {
    let interface = Interface::open(own)?;
    let description = interface.describe()?;
    // Those that come first (BOT, section 4).
    let first = |kind| {
        let mut all = description.endpoints.iter().flatten();
        all.find(|endpoint| endpoint.kind == kind).map(|endpoint| endpoint.address)
    };
    let [Some(gives), Some(takes)] = [first(Kind::BulkIn), first(Kind::BulkOut)] else {
        return Err(Problem::HasNoEndpoints);
    };
    let memory = Owned::new(create_memory(OWN_SIZE as u64)?);
    map(own.space, SHARED, memory.get(), 0, OWN_SIZE as u64, Rights::READ.and(Rights::WRITE))?;
    let own_loan = interface.lend(memory.get(), OWN_PAGES)?;
    // SAFETY: it is there, with zeros, and nothing takes it away. Both sides only see it as atomics.
    let own = unsafe { core::slice::from_raw_parts(SHARED as *const AtomicU32, OWN_SIZE / size_of::<u32>()) };
    Ok(Stick { interface, number: description.number, endpoints: [gives, takes], own, own_loan })
}

/// A partition, and where its two doors lead to: that of those who only read, and that of whoever also writes.
struct Doors {
    partition: Partition,
    reads: Origin,
    writes: Origin,
}

/// Something that a client has lent.
struct Loan {
    owner: Connection,
    number: u8,
    pages: u8,
}

/// Attends to a disk until somebody asks the program to finish. `channel` is the one that it started with.
pub fn run(own: &Own, channel: Handle) -> Result<(), Problem> {
    let init = Init::new(own.find(INIT).expect("it is in the table"));
    let stick = open(own)?;
    let mut service = Service {
        server: Server::new(channel),
        disk: None,
        doors: [const { None }; _],
        loans: [const { None }; _],
        told: None,
    };
    match look(&stick) {
        Ok((disk, partitions)) => {
            let size = disk.count() / ((1 << 20) / SECTOR as u64);
            let count = partitions.iter().flatten().count();
            log!(
                "a disk of {size} MiB, with {count} {}",
                if count == 1 { "partition" } else { "partitions" }
            );
            for (doors, partition) in service.doors.iter_mut().zip(partitions.into_iter().flatten()) {
                *doors = Some(introduce(&mut service.server, &init, partition)?);
            }
            service.disk = Some(disk);
        }
        Err(Wrong::Disk(disk::Problem::Wire(failure))) if is_the_end(failure) => return Err(failure.into()),
        // It has to be here until the disk is not. If not, somebody would start it again.
        Err(why) => log!("nobody can use this disk: {why}"),
    }
    init.say_that_all_is_found()?;
    loop {
        match service.server.wait_or(Some(on(ConditionKind::CLOSED, stick.interface.channel()))) {
            Event::Own => return Err(Failure::Gone.into()),
            Event::Finish => return Ok(()),
            Event::Opened(_) => (),
            Event::Closed(connection) => service.give_back(&stick, |_, owner| owner == connection)?,
            Event::Request(connection, reply) => service.attend(&stick, connection, reply)?,
        }
    }
}

type Wrong = gpt::Wrong<disk::Problem>;

fn look(stick: &Stick) -> Result<(Disk<&Stick>, Partitions), Wrong> {
    let mut disk = Disk::start(stick).map_err(Wrong::Disk)?;
    let partitions = gpt::find(disk.count(), |sector| disk.look(sector))?;
    Ok((disk, partitions))
}

/// Makes the doors of a partition, and gives the other sides to `init`.
fn introduce(server: &mut Server, init: &Init, partition: Partition) -> Result<Doors, Problem> {
    const CLIENT: Name = Name::new("client");
    const { assert!(2 * MOST_PARTITIONS <= MAX_DOORS, "there is no room for all") };
    let [reads, writes] = [create_channel()?, create_channel()?].map(|sides| sides.map(Owned::new));
    let ([its_reads, reads], [its_writes, writes]) = (reads, writes);
    init.tell_of_partition(partition, its_reads, its_writes)?;
    let mut add = |side| server.add(CLIENT, side).ok_or(Error::OUT_OF_MEMORY);
    Ok(Doors { partition, reads: add(reads)?, writes: add(writes)? })
}

/// Whether nothing else can be done with that disk.
fn is_the_end(failure: Failure) -> bool {
    !matches!(failure, Failure::Device(_))
}

struct Service<'a> {
    server: Server,
    /// If it can be used.
    disk: Option<Disk<&'a Stick>>,
    doors: [Option<Doors>; MOST_PARTITIONS],
    /// One of those of the interface is for this program.
    loans: [Option<Loan>; MOST_OF_ONE - 1],
    /// The last thing that went wrong, so that it is not in the log many times.
    told: Option<disk::Problem>,
}

impl Service<'_> {
    /// Ends the loans of those clients.
    fn give_back(
        &mut self,
        stick: &Stick,
        is_one: impl Fn(&Server, Connection) -> bool,
    ) -> Result<(), Failure> {
        for loan in &mut self.loans {
            if let Some(loan) = loan.take_if(|loan| is_one(&self.server, loan.owner)) {
                stick.interface.give_back(loan.number)?;
            }
        }
        Ok(())
    }

    fn attend(&mut self, stick: &Stick, connection: Connection, reply: Option<Owned>) -> Result<(), Failure> {
        let mut bytes = [0; Description::LEN];
        let result = self.obey(stick, connection, &mut bytes);
        let end = match result {
            Err(Trouble::End(failure)) => Some(failure),
            _ => None,
        };
        let answer: Answer = match result {
            Ok(len) => Ok(&bytes[..len]),
            Err(Trouble::Answer(fault)) => Err(fault),
            Err(Trouble::End(_)) => Err(Fault::Over),
        };
        if let Some(reply) = reply {
            let mut letter = Letter::EMPTY;
            write_answer(answer, &mut letter);
            answer_with(reply, &letter);
        }
        end.map_or(Ok(()), Err)
    }

    /// Does what the last message says. Gives how long the answer is.
    fn obey(
        &mut self,
        stick: &Stick,
        connection: Connection,
        answer: &mut [u8; Description::LEN],
    ) -> Result<usize, Trouble> {
        let refused = Trouble::Answer(Fault::Refused);
        let request = Request::read(&self.server.letter).ok_or(refused)?;
        if matches!(request, Request::Lend(..)) && self.loans.iter().all(Option::is_some) {
            // The one that had them could have gone.
            self.give_back(stick, Server::has_gone).map_err(Trouble::End)?;
        }
        let origin = self.server.origin(connection).ok_or(refused)?;
        let is_its = |doors: &&Doors| doors.reads == origin || doors.writes == origin;
        let doors = self.doors.iter().flatten().find(is_its).ok_or(refused)?;
        let (partition, can_write) = (doors.partition, doors.writes == origin);
        let disk = self.disk.as_mut().ok_or(refused)?;
        let is_its = |loan: &Loan, number: u8| loan.owner == connection && loan.number == number;
        let result = match request {
            Request::Describe => {
                *answer = Description { partition, can_write }.write();
                return Ok(answer.len());
            }
            // The server closes the memory, because the loan does not need it.
            Request::Lend(memory, pages) => {
                let place = self.loans.iter_mut().find(|loan| loan.is_none()).ok_or(refused)?;
                answer[0] = match stick.interface.lend(memory, pages.into()) {
                    Ok(number) => number,
                    Err(Failure::Gone) => return Err(Trouble::End(Failure::Gone)),
                    // It is not a memory, or not as big as that.
                    Err(_) => return Err(refused),
                };
                *place = Some(Loan { owner: connection, number: answer[0], pages });
                return Ok(1);
            }
            Request::GiveBack(number) => {
                let mut loans = self.loans.iter_mut();
                let place = loans.find(|loan| loan.as_ref().is_some_and(|loan| is_its(loan, number)));
                *place.ok_or(refused)? = None;
                return stick.interface.give_back(number).map(|()| 0).map_err(Trouble::End);
            }
            request @ (Request::Read(piece) | Request::Write(piece)) => {
                let loan =
                    self.loans.iter().flatten().find(|loan| is_its(loan, piece.loan)).ok_or(refused)?;
                let first = piece.first_in(&partition).ok_or(refused)?;
                let place = piece.place(loan.pages).ok_or(refused)?;
                match request {
                    Request::Read(_) => disk.read(first, place),
                    _ if can_write => disk.write(first, place),
                    _ => return Err(refused),
                }
            }
            Request::Sync if can_write => disk.sync(),
            Request::Sync => return Err(refused),
        };
        result.map(|()| 0).map_err(|problem| {
            if self.told != Some(problem) {
                log!("the disk fails: {problem}");
                self.told = Some(problem);
            }
            Trouble::from(problem)
        })
    }
}

/// Why something is not done.
#[derive(Clone, Copy)]
enum Trouble {
    /// Only that.
    Answer(Fault),
    /// Nor anything else.
    End(Failure),
}

impl From<disk::Problem> for Trouble {
    fn from(problem: disk::Problem) -> Self {
        use disk::Problem as Its;
        Self::Answer(match problem {
            Its::Wire(failure) if is_the_end(failure) => return Self::End(failure),
            Its::Protected => Fault::Protected,
            Its::Changed => Fault::Over,
            Its::Lost => Fault::Lost,
            Its::Outside => Fault::Refused,
            _ => Fault::Failed,
        })
    }
}
