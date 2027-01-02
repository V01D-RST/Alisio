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

//! A program that finds devices, which come and go when it says so, and their drivers: see `system::manager`.

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{DEVICE, LOG_SERVICE, receive_own};
use system::devices::{Connection, Identity, Which};
use system::doors::connect;
use system::log;
use system::manager::requests::*;
use system::manager::table::{Entry, Kind};
use system::messages::{ask, create_channel, receive, send};
use system::names::Name;
use system::objects::Owned;
use system::server::{Event, Origin, Server};
use system::waits::*;

use crate::services::{self, BY_MISTAKE, fail, service};
use crate::team::{MS, soon};

/// Finds devices, and asks `init` what becomes of them.
pub const FINDS_DEVICES: u64 = CHILDREN + 50;
/// Drives one of them, and does what that device says.
pub const DRIVES_A_TOY: u64 = CHILDREN + 51;

const FINDER: Name = Name::new("finder");
const TOY: Name = Name::new("toy");
const SECOND_TOY: Name = Name::new("toy-2");
const VENDOR: u16 = 0x1234;
/// The class of what has a driver, and that of what does not.
const DRIVEN: u32 = 0xfe_0101;
const STRANGE: u32 = 0xfe_0102;

pub const TABLE: &[Entry] = &[
    Entry {
        asks_init: true,
        finds_devices: true,
        kind: Kind::Session,
        ..service(FINDER, FINDS_DEVICES, &[LOG_SERVICE])
    },
    Entry { drives: Some(Which::Interface(DRIVEN)), ..service(TOY, DRIVES_A_TOY, &[LOG_SERVICE]) },
    services::LOG,
];
/// All those of `init`, with the drivers.
const MOST_PROGRAMS: usize = 20;
/// What `init` can know at the same time.
const MOST_FOUND: usize = 64;

/// What a device tells its driver.
#[derive(Clone, Copy)]
#[repr(u8)]
enum Order {
    /// Work until the device is not there.
    Work = 1,
    /// Listen to nobody.
    Ignore = 2,
    Fail = 3,
    /// End as if there were nothing to do.
    Leave = 4,
}

pub fn be_a_toy(channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    let door = own.find(DEVICE).expect("the manager gives it");
    // It can be over at any moment.
    let Ok(connection) = connect(door, soon()) else { return };
    let mut letter = Letter::EMPTY;
    if ask(connection.get(), &mut letter, soon()).is_err() {
        return;
    }
    let is = |order: Order| letter.bytes() == [order as u8];
    if is(Order::Work) {
        let mut server = Server::new(channel);
        let is_over = on(ConditionKind::CLOSED, connection.get());
        while !matches!(server.wait_or(Some(is_over)), Event::Own | Event::Finish) {}
    } else if is(Order::Ignore) {
        _ = wait_any(&[], NEVER);
    } else if is(Order::Fail) {
        fail(BY_MISTAKE);
    }
}

fn identity(model: u16, class: u32) -> Identity {
    Identity { connection: Connection::Usb, vendor: VENDOR, model, class }
}

struct Finder {
    init: Init,
    server: Server,
    /// Those that are there, with the times that a driver has asked for its order.
    toys: [Option<(Origin, Order, u32)>; MOST_PROGRAMS],
}

impl Finder {
    /// Something new is there.
    fn plug(&mut self, model: u16, order: Order) -> Origin {
        let [its, own] = create_channel().expect("there is memory").map(Owned::new);
        let origin = self.server.add(Name::new("driver"), own).expect("there is room");
        self.init.tell_of(identity(model, DRIVEN), its).expect("it listens");
        let place = self.toys.iter_mut().find(|toy| toy.is_none()).expect("there are not so many");
        *place = Some((origin, order, 0));
        origin
    }

    fn unplug(&mut self, origin: Origin) {
        self.server.remove(origin);
        self.toys.iter_mut().for_each(|toy| _ = toy.take_if(|(other, ..)| *other == origin));
    }

    fn visits(&self, origin: Origin) -> u32 {
        self.toys.iter().flatten().find(|(other, ..)| *other == origin).map_or(0, |(.., visits)| *visits)
    }

    /// Attends to the drivers until then.
    fn work_until(&mut self, is_it: impl Fn(&Self) -> bool) {
        let limit = soon();
        while !is_it(self) {
            assert!(now() < limit, "nothing happens");
            let Some(event) = self.server.wait_until(None, after(2 * MS)) else { continue };
            self.attend(event);
        }
    }

    /// Returns whether this has to finish.
    fn attend(&mut self, event: Event) -> bool {
        match event {
            Event::Request(connection, reply) => {
                let (_, order, visits) = self.toy_of(connection);
                *visits += 1;
                let order = *order;
                self.server.answer(reply, &[order as u8]);
            }
            Event::Finish => return true,
            _ => (),
        }
        false
    }

    fn toy_of(&mut self, connection: system::server::Connection) -> &mut (Origin, Order, u32) {
        let origin = self.server.origin(connection);
        self.toys.iter_mut().flatten().find(|(other, ..)| Some(*other) == origin).expect("it is there")
    }

    fn program(&self, name: Name) -> Option<Program> {
        self.init.programs().find(|program| program.name == name)
    }

    /// Until the last driver has ended. The place of the first toy is there all the time.
    fn work_until_nobody_drives(&mut self) {
        self.work_until(|finder| {
            finder.init.programs().count() == TABLE.len() && finder.is(TOY, State::Over)
        });
    }

    fn is(&self, name: Name, state: State) -> bool {
        self.program(name).is_some_and(|program| program.state == state)
    }

    /// Those that it knows of that model, and who drives each one.
    fn drivers_of(&self, model: u16) -> impl Iterator<Item = Option<Name>> {
        let is_it = move |device: &Device| matches!(device.what, Thing::Device(what) if (what.vendor, what.model) == (VENDOR, model));
        self.init.devices().filter(is_it).map(|device| device.driver)
    }
}

pub fn find_devices(channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    let init = Init::new(own.find(INIT).expect("it is in the table"));
    let mut finder = Finder { init, server: Server::new(channel), toys: [const { None }; _] };
    let starts = finder.program(FINDER).expect("it is this one").starts;
    if starts == 1 {
        come_and_go(&mut finder);
        go_while_the_driver_fails(&mut finder);
        be_too_many(&mut finder);
        lie(own.find(INIT).expect("it is in the table"), &finder);
        finder.plug(1, Order::Work);
        finder.plug(2, Order::Ignore);
        finder.work_until(|finder| finder.is(SECOND_TOY, State::Running));
        fail(BY_MISTAKE);
    }
    // Nothing is left of what the last one had found.
    finder.work_until_nobody_drives();
    assert_eq!(finder.drivers_of(1).chain(finder.drivers_of(2)).count(), 0);
    log!("self-test: when who finds devices fails, their drivers end");
    finish(finder);
}

fn come_and_go(finder: &mut Finder) {
    assert!(finder.is(TOY, State::Over), "there is nothing to drive");
    let first = finder.plug(1, Order::Work);
    finder.work_until(|finder| finder.visits(first) == 1);
    let second = finder.plug(2, Order::Work);
    finder.work_until(|finder| finder.visits(second) == 1);
    let [its, _strange] = create_channel().expect("there is memory").map(Owned::new);
    finder.init.tell_of(identity(3, STRANGE), its).expect("it listens");
    assert!(finder.drivers_of(1).eq([Some(TOY)]));
    assert!(finder.drivers_of(2).eq([Some(SECOND_TOY)]));
    assert!(finder.drivers_of(3).eq([None]), "nobody knows what that is");
    assert_eq!(finder.init.programs().count(), TABLE.len() + 1);

    finder.unplug(first);
    finder.work_until(|finder| finder.drivers_of(1).count() == 0 && !finder.is(TOY, State::Running));
    assert!(finder.is(SECOND_TOY, State::Running), "it has nothing to do with that");
    // The one that comes has the first name, which is free, and nobody has failed with it.
    let third = finder.plug(1, Order::Work);
    finder.work_until(|finder| finder.visits(third) == 1);
    assert!(finder.drivers_of(1).eq([Some(TOY)]));
    assert_eq!(finder.program(TOY).map(|toy| toy.starts), Some(1));
    // Nobody waits for ever for one that does not listen.
    let deaf = finder.plug(4, Order::Ignore);
    finder.work_until(|finder| finder.visits(deaf) == 1);
    for toy in [second, third, deaf] {
        finder.unplug(toy);
    }
    finder.work_until_nobody_drives();
    assert_eq!(finder.drivers_of(1).chain(finder.drivers_of(2)).chain(finder.drivers_of(4)).count(), 0);
    log!("self-test: each device had a driver while it was there");
}

fn go_while_the_driver_fails(finder: &mut Finder) {
    for order in [Order::Fail, Order::Leave] {
        // It does not matter when: while a driver starts, works or fails, or while the next one waits.
        for time in 0..40 {
            let toy = finder.plug(5, order);
            let limit = after(time * MS / 2);
            finder.work_until(|_| now() >= limit);
            finder.unplug(toy);
        }
        finder.work_until_nobody_drives();
        // That was not a failure of anybody, but this is, until nobody else comes.
        let toy = finder.plug(6, order);
        finder.work_until(|finder| finder.visits(toy) >= 5 && finder.is(TOY, State::Over));
        assert!(finder.drivers_of(6).eq([Some(TOY)]));
        let visits = finder.visits(toy);
        finder.unplug(toy);
        finder.work_until_nobody_drives();
        // Another device has done nothing.
        let toy = finder.plug(6, Order::Work);
        finder.work_until(|finder| finder.visits(toy) == 1);
        assert!(finder.is(TOY, State::Running));
        finder.unplug(toy);
        finder.work_until_nobody_drives();
        assert_eq!(visits, 5);
    }
    log!("self-test: what fails with a device does not matter for the next one");
}

fn be_too_many(finder: &mut Finder) {
    const ROOM: usize = MOST_PROGRAMS - (TABLE.len() - 1);
    let toys: [_; ROOM + 1] = core::array::from_fn(|_| finder.plug(7, Order::Work));
    let has_driver = |finder: &Finder| finder.drivers_of(7).flatten().count();
    finder.work_until(|finder| toys.iter().map(|toy| finder.visits(*toy)).sum::<u32>() == ROOM as u32);
    assert_eq!((finder.drivers_of(7).count(), has_driver(finder)), (ROOM + 1, ROOM));
    // When one goes, there is a place for the one that waits.
    let (first, others) = toys.split_first().expect("there are many");
    finder.unplug(*first);
    finder.work_until(|finder| others.iter().all(|toy| finder.visits(*toy) == 1));

    let is_closed = |side: &Owned| wait_for(ConditionKind::CLOSED, side.get(), NOW).is_ok();
    let sides: [_; MOST_FOUND] = core::array::from_fn(|_| {
        let [its, own] = create_channel().expect("there is memory").map(Owned::new);
        finder.init.tell_of(identity(8, STRANGE), its).expect("it listens");
        // It has read that before it answers this. So many messages could not wait for it.
        assert!(finder.init.ask(Request::Memory).is_ok());
        own
    });
    assert_eq!(finder.drivers_of(8).count(), MOST_FOUND - ROOM);
    assert_eq!(sides.iter().filter(|side| is_closed(side)).count(), ROOM);
    assert!(sides[..MOST_FOUND - ROOM].iter().all(|side| !is_closed(side)));
    drop(sides);
    others.iter().for_each(|toy| finder.unplug(*toy));
    finder.work_until_nobody_drives();
    assert_eq!(finder.drivers_of(7).chain(finder.drivers_of(8)).count(), 0);
    log!("self-test: there is a limit for the devices, and for their drivers");
}

/// `channel` is the one with `init`.
fn lie(channel: Handle, finder: &Finder) {
    // This is not a door.
    let event = create_event(0).map(Owned::new).expect("there is memory");
    finder.init.tell_of(identity(9, DRIVEN), event).expect("it listens");
    // And these are none, or two.
    let right = {
        let [its, own] = create_channel().expect("there is memory").map(Owned::new);
        let door = create_event(0).map(Owned::new).expect("there is memory");
        Init::new(own.get()).tell_of(identity(9, DRIVEN), door).expect("there is room");
        let mut letter = Letter::EMPTY;
        assert_eq!(receive(its.get(), &mut letter, NOW), Ok(None));
        letter.handles().iter().for_each(|handle| drop(Owned::new(*handle)));
        letter
    };
    for count in [0, 2] {
        let sides = create_channel().expect("there is memory").map(Owned::new);
        let mut wrong = Letter::EMPTY;
        wrong.write(right.bytes(), &sides.each_ref().map(Owned::get)[..count]);
        send(channel, &wrong).expect("it listens");
        assert_eq!(finder.drivers_of(9).count(), 0);
        if count == 2 {
            // They are not of this program any more, and `init` has closed them.
            sides.into_iter().for_each(|side| _ = side.release());
        }
    }
    log!("self-test: init does not believe that anything is a device");
}

/// Whoever finds devices is there until their drivers have ended, because they could need it.
fn finish(mut finder: Finder) {
    let toys = [1, 2].map(|model| finder.plug(model, Order::Work));
    finder.work_until(|finder| toys.iter().all(|toy| finder.visits(*toy) == 1));
    assert_eq!(finder.init.ask(Request::Restart), Ok(Answer::Done));
    let [its, own] = create_channel().expect("there is memory").map(Owned::new);
    finder.init.tell_of(identity(3, DRIVEN), its).expect("it listens");
    assert_eq!(wait_for(ConditionKind::CLOSED, own.get(), soon()), Ok(()), "it is late for that");
    let limit = soon();
    loop {
        let event = finder.server.wait_until(None, limit).expect("nobody told this to finish");
        if finder.attend(event) {
            break;
        }
    }
    assert!([TOY, SECOND_TOY].iter().all(|name| finder.is(*name, State::Over)));
    log!("self-test: who finds devices ends after their drivers");
}
