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

//! What `usb` does with its controller: tells `init` what there is, and does what the drivers ask for.

use core::mem::{ManuallyDrop, MaybeUninit};
use core::pin::Pin;
use core::sync::atomic::AtomicU32;

use alisio_abi::program::*;

use super::bus::{Bus, MOST_PAGES, Memory, TASKS, pages};
use super::devices::{Ended, Interface};
use super::door::{Answer, Data, Description, Endpoint, Part, Request, is_allowed};
use super::loans::{self, MOST_LOANS};
use super::memory::{PAGE, Shared};
use super::registers::Machine;
use super::start::{self, Failure};
use super::turns::place_all;
use crate::birth::{DEVICE, Own};
use crate::devices::{Device, Identity, Registers};
use crate::log;
use crate::manager::requests::{INIT, Init};
use crate::messages::{create_channel, send};
use crate::names::Name;
use crate::objects::{Owned, create_memory, map};
use crate::server::{Connection, Event, MAX_DOORS, Origin, Server, answer_with};
use crate::waits::{after, now, on, wait_any};

/// Nothing else in that program uses these addresses.
const REGISTERS: u64 = 0x1_0000_0000;
const SHARED: u64 = 0x2_0000_0000;
const _: () = assert!(REGISTERS + (u32::MAX as u64) < SHARED, "the registers could be over the memory");

/// What does not fit on the stack.
pub struct Statics {
    pub memory: MaybeUninit<Memory>,
    /// Where each page is for the controller.
    pub addresses: [u64; MOST_PAGES],
    pub tasks: [MaybeUninit<u64>; TASKS * SIZE_OF_TASK / 8],
    /// What the drivers have lent, by the number that each one has. If this program ends, it is not here where
    /// they are closed, but in the kernel, after stopping the controller.
    pub loans: [Option<Owned>; MOST_LOANS],
}

/// More than what one needs now, in bytes.
const SIZE_OF_TASK: usize = 2048;

impl Statics {
    /// All zeros, so that it takes no room in the file of the program.
    pub const EMPTY: Self = Self {
        memory: MaybeUninit::zeroed(),
        addresses: [0; _],
        tasks: [MaybeUninit::zeroed(); _],
        loans: [const { None }; _],
    };
}

/// The controller, through the kernel.
struct Pc(Registers);

impl Machine for Pc {
    fn size(&self) -> u64 {
        self.0.size()
    }

    fn read(&self, offset: u64) -> u32 {
        self.0.read(offset)
    }

    fn write(&self, offset: u64, value: u32) {
        // SAFETY: the only addresses that the driver knows are those of the memory that is lent to it, which
        // is only for this: see `Shared`.
        unsafe { self.0.write(offset, value) };
    }

    fn write_long(&self, offset: u64, value: u64) {
        // SAFETY: as above.
        unsafe { self.0.write_long(offset, value) };
    }

    fn now(&self) -> u64 {
        now()
    }

    fn rest(&self, nanoseconds: u64) {
        _ = wait_any(&[], after(nanoseconds));
    }
}

/// Why the program ends.
pub enum Problem {
    Controller(Failure),
    Kernel(Error),
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self::Controller(failure)
    }
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Self::Kernel(error)
    }
}

impl core::fmt::Display for Problem {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Self::Controller(failure) => failure.fmt(f),
            Self::Kernel(error) => write!(f, "the kernel says {error:?}"),
        }
    }
}

/// Drives the controller until somebody asks the program to finish. `channel` is the one that it started with.
pub fn run(own: &Own, channel: Handle, statics: &'static mut Statics) -> Result<(), Problem> {
    let [device, init] = [DEVICE, INIT].map(|name| own.find(name).expect("it is in the table"));
    let device = Device::drive(device)?;
    let machine = Pc(device.registers(0, own.space, REGISTERS)?);
    // Before this, it could be using memory that now is of somebody else.
    let capabilities = start::stop(&machine)?;
    let count = pages(&capabilities);
    let addresses = statics.addresses.get_mut(..count).ok_or(Failure::Strange)?;
    let size = count * PAGE;
    let shared = Owned::new(create_memory(size as u64)?);
    map(own.space, SHARED, shared.get(), 0, size as u64, Rights::READ.and(Rights::WRITE))?;
    let interrupt = device.listen(0)?;
    // SAFETY: this program only sees it as atomics, below, and the controller has nothing half done.
    let loan = unsafe { device.lend(shared.get(), 0, Rights::READ.and(Rights::WRITE), addresses) }?;
    // The same as for those of `Statics::loans`: if this fails, the controller could still be using it.
    let _loan = ManuallyDrop::new(loan);
    // SAFETY: it is there, with zeros, and nothing takes it away.
    let words = unsafe { core::slice::from_raw_parts(SHARED as *const AtomicU32, size / size_of::<u32>()) };
    let bus = Bus::start(machine, capabilities, Shared::new(words, addresses), &mut statics.memory)?;
    let tasks = place_all(&mut statics.tasks, TASKS, || bus.work());
    // Whoever tests this waits for it.
    log!("ready");
    let mut lender = Lender { device: &device, loans: &mut statics.loans };
    attend(&bus, tasks, interrupt.get(), &Init::new(init), Server::new(channel), &mut lender)?;
    Ok(bus.finish()?)
}

/// Lets the controller use the memory of the drivers.
struct Lender<'a> {
    device: &'a Device,
    loans: &'a mut [Option<Owned>; MOST_LOANS],
}

impl Lender<'_> {
    /// Gives the number of that loan. The kernel looks at whether the memory is one, and as big as that.
    fn lend<M: Machine>(
        &mut self,
        bus: &Bus<M>,
        interface: Interface,
        memory: Handle,
        count: u8,
    ) -> Option<usize> {
        let mut pages = [0; loans::MOST_PAGES];
        let pages = pages.get_mut(..count.into()).filter(|pages| !pages.is_empty())?;
        // SAFETY: this program does not see it. For the one that sent it, it is as if another program had it
        // too. And the controller has never seen it.
        let loan = unsafe { self.device.lend(memory, 0, Rights::READ.and(Rights::WRITE), pages) }.ok()?;
        let number = bus.lend(interface, pages)?;
        self.loans[number] = Some(loan);
        Some(number)
    }

    /// Ends those that nobody needs.
    fn clean<M: Machine>(&mut self, bus: &Bus<M>) {
        while let Some(number) = bus.next_unused() {
            self.loans[number] = None;
        }
    }
}

/// An interface, with the door that leads to it.
struct Place {
    interface: Interface,
    identity: Identity,
    origin: Origin,
    driver: Option<Driver>,
}

/// The last program that has come through that door. If there was another one, it had failed, or it should not
/// be there.
struct Driver {
    connection: Connection,
    /// It has asked the device for something, and waits for the answer.
    reply: Option<Owned>,
    /// From which endpoints it waits for something.
    reads: Endpoints,
}

impl Driver {
    fn new(connection: Connection) -> Self {
        Self { connection, reply: None, reads: Endpoints::default() }
    }

    fn waits_for(&self, ended: Ended) -> bool {
        match ended {
            Ended::Request => true,
            Ended::Data(address) => self.reads.has(address),
        }
    }
}

/// Some of those that give something, by their address: a bit for the number of each one.
#[derive(Clone, Copy, Debug, Default)]
struct Endpoints(u16);

impl Endpoints {
    fn bit(address: u8) -> u16 {
        1 << (address & 0xf)
    }

    fn has(self, address: u8) -> bool {
        self.0 & Self::bit(address) != 0
    }

    fn add(&mut self, address: u8) {
        self.0 |= Self::bit(address);
    }

    fn remove(&mut self, address: u8) {
        self.0 &= !Self::bit(address);
    }
}

fn attend<M: Machine, T: Future>(
    bus: &Bus<M>,
    mut tasks: Pin<&mut [T]>,
    interrupt: Handle,
    init: &Init,
    mut server: Server,
    lender: &mut Lender,
) -> Result<(), Failure> {
    // Each one has a door that no other one has.
    let mut places: [Option<Place>; MAX_DOORS] = [const { None }; _];
    let mut has_told_all = false;
    loop {
        bus.turn(tasks.as_mut());
        if let Some(failure) = bus.failure() {
            return Err(failure);
        }
        for place in &mut places {
            // When its door is closed, `init` and the driver know that it is not there. And if it is `init` who
            // has closed it, nobody will ever use it.
            let is_over =
                |place: &mut Place| !bus.has_interface(place.interface) || !server.has(place.origin);
            if let Some(place) = place.take_if(is_over) {
                server.remove(place.origin);
                bus.leave(place.interface);
            }
        }
        lender.clean(bus);
        while server.has_room()
            && let Some((interface, identity)) = bus.next_interface()
        {
            match introduce(&mut server, init, identity) {
                Ok(origin) => {
                    let free = places.iter_mut().find(|place| place.is_none());
                    let place = Place { interface, identity, origin, driver: None };
                    *free.expect("there is a door for it") = Some(place);
                }
                Err(error) => log!("nobody will know that {identity} is there: the kernel says {error:?}"),
            }
        }
        // If there is no room, something could be left that nobody knows about.
        if !has_told_all && server.has_room() && bus.has_settled() {
            has_told_all = init.say_that_all_is_found().is_ok();
        }
        places.iter_mut().flatten().for_each(|place| tell(bus, &mut server, place));

        let event = server.wait_until(Some(on(ConditionKind::ACTIVE, interrupt)), bus.limit());
        match event {
            Some(Event::Opened(connection)) => {
                let Some(place) = find(&mut places, server.origin(connection)) else { continue };
                if let Some(before) = place.driver.replace(Driver::new(connection)) {
                    server.close(before.connection);
                }
                bus.leave(place.interface);
            }
            Some(Event::Closed(connection)) => {
                let is_its = |driver: &mut Driver| driver.connection == connection;
                for place in places.iter_mut().flatten() {
                    if place.driver.take_if(is_its).is_some() {
                        bus.leave(place.interface);
                    }
                }
            }
            Some(Event::Request(connection, reply)) => {
                let place = find(&mut places, server.origin(connection));
                obey(bus, &mut server, lender, connection, place, reply);
            }
            Some(Event::Finish) => return Ok(()),
            // The controller has something to say, or a task has waited for long enough.
            Some(Event::Own) | None => (),
        }
    }
}

fn find(places: &mut [Option<Place>], origin: Option<Origin>) -> Option<&mut Place> {
    places.iter_mut().flatten().find(|place| Some(place.origin) == origin)
}

/// Makes a door for something new, and gives the other side to `init`.
fn introduce(server: &mut Server, init: &Init, identity: Identity) -> Result<Origin, Error> {
    const DRIVER: Name = Name::new("driver");
    let [its, own] = create_channel()?.map(Owned::new);
    init.tell_of(identity, its)?;
    Ok(server.add(DRIVER, own).expect("there is room"))
}

/// Gives the driver what it was waiting for.
fn tell<M: Machine>(bus: &Bus<M>, server: &mut Server, place: &mut Place) {
    let mut letter = Letter::EMPTY;
    while let Some(driver) = &mut place.driver {
        let wants = |ended| driver.waits_for(ended);
        let ended = bus.take(place.interface, wants, |ended, result| {
            let answer = result.map_or_else(|problem| Answer::Failed(problem.into()), Answer::Done);
            match ended {
                Ended::Request => answer.write(&mut letter, &[]),
                Ended::Data(address) => Data { address, answer }.write(&mut letter),
            }
            ended
        });
        match ended {
            Some(Ended::Request) => _ = driver.reply.take().map(|reply| answer_with(reply, &letter)),
            Some(Ended::Data(address)) => {
                driver.reads.remove(address);
                let channel = server.channel(driver.connection);
                if !channel.is_some_and(|channel| send(channel, &letter).is_ok()) {
                    // It is not there, or it asks for a lot and reads nothing.
                    server.close(driver.connection);
                    place.driver = None;
                    bus.leave(place.interface);
                }
            }
            None => return,
        }
    }
}

/// Does what the driver asks for, or starts to. Its message is the last one of the server.
fn obey<M: Machine>(
    bus: &Bus<M>,
    server: &mut Server,
    lender: &mut Lender,
    connection: Connection,
    place: Option<&mut Place>,
    reply: Option<Owned>,
) {
    let mut letter = Letter::EMPTY;
    Answer::Refused.write(&mut letter, &[]);
    if let Some(Place { interface, identity, driver: Some(driver), .. }) = place
        && let Some((number, endpoints)) = bus.describe(*interface)
    {
        match Request::read(&server.letter) {
            Some(Request::Describe) => {
                let endpoints = endpoints.map(|endpoint| endpoint.map(Endpoint::from));
                let mut bytes = [0; Description::MOST];
                let len = Description { identity: *identity, number, endpoints }.write(&mut bytes);
                Answer::Done(&bytes[..len]).write(&mut letter, &[]);
            }
            Some(Request::Control(setup, sent)) => {
                if is_allowed(setup, number) && bus.ask(*interface, setup, sent) {
                    driver.reply = reply;
                    return;
                }
            }
            Some(Request::Read(address)) => {
                if bus.read(*interface, address) {
                    driver.reads.add(address);
                } else if let Some(channel) = server.channel(connection) {
                    Data { address, answer: Answer::Refused }.write(&mut letter);
                    // If it does not read what there is, it would not see this either.
                    _ = send(channel, &letter);
                }
                return;
            }
            // The server closes the memory, because the loan does not need it.
            Some(Request::Lend(memory, count)) => {
                if let Some(number) = lender.lend(bus, *interface, memory, count) {
                    Answer::Done(&[number as u8]).write(&mut letter, &[]);
                }
            }
            Some(Request::GiveBack(loan)) => {
                if bus.take_back(*interface, loan.into()) {
                    Answer::Done(&[]).write(&mut letter, &[]);
                }
            }
            Some(Request::Move(Part { address, loan, offset, len }))
                if bus.start_moving(*interface, address, loan.into(), offset as usize, len as usize) =>
            {
                driver.reply = reply;
                return;
            }
            Some(Request::StartAgain) if bus.start_again(*interface) => {
                driver.reply = reply;
                return;
            }
            Some(Request::Move(_) | Request::StartAgain) | None => (),
        }
    }
    if let Some(reply) = reply {
        answer_with(reply, &letter);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_can_wait_for_several_endpoints() {
        let mut reads = Endpoints::default();
        let all = |reads: Endpoints| [0x81, 0x82, 0x8f].map(|address| reads.has(address));
        assert_eq!(all(reads), [false; 3]);
        [0x81, 0x81, 0x8f].into_iter().for_each(|address| reads.add(address));
        assert_eq!(all(reads), [true, false, true]);
        reads.remove(0x81);
        assert_eq!(all(reads), [false, false, true]);
    }
}
