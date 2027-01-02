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

//! A driver of a USB keyboard that asks for what it should not, and fails, with the true program behind its door:
//! see `system::usb::service`.

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{LOG_SERVICE, Own, receive_own};
use system::devices::Which;
use system::log;
use system::manager::requests::{self, INIT, Init, Program};
use system::manager::table::Entry;
use system::messages::{ask, send};
use system::names::Name;
use system::objects::{Owned, copy, create_memory};
use system::server::{Event, Server};
use system::usb::blocks::Setup;
use system::usb::contexts::Kind;
use system::usb::door::{Answer, Data, Endpoint, Failure, Fault, Interface, Part, Request};
use system::usb::loans::MOST_OF_ONE;
use system::waits::*;

use crate::services::{self, ADD, BY_MISTAKE, COUNTER, COUNTS, fail, once, request, service, service_of};
use crate::team::{MS, SECOND, sleep, soon};

/// Drives a USB keyboard, but not as the others do.
pub const ABUSES_USB: u64 = CHILDREN + 52;
/// Is there until that one has done all.
pub const WAITS_FOR_THE_DRIVER: u64 = CHILDREN + 53;

const DRIVER: Name = Name::new("driver");
const PATIENT: Name = Name::new("patient");
const USB: Name = Name::new("usb");
/// How many times it starts: after it fails, and after it has done all.
const LIVES: u64 = 3;

pub const TABLE: &[Entry] = &[
    Entry { asks_init: true, ..once(PATIENT, WAITS_FOR_THE_DRIVER, &[LOG_SERVICE]) },
    Entry {
        finds_devices: true,
        drives: Some(Which::Class(0x0c_0330)),
        ..Entry::service(USB, "usb", &[LOG_SERVICE])
    },
    Entry {
        drives: Some(Which::Interface(0x03_0101)),
        ..service(DRIVER, ABUSES_USB, &[LOG_SERVICE, COUNTER])
    },
    service(COUNTER, COUNTS, &[LOG_SERVICE]),
    services::LOG,
];

/// Where a keyboard says which keys are down.
const KEYS: u8 = 0x81;
/// The description of the reports, which is only for the interface (HID 1.11, section 7.1.1).
const ASK_REPORTS: Setup = Setup::new(0x81, 6, 0x2200, 0, 256);
/// HID 1.11, section 7.2.5.
const ASK_PROTOCOL: Setup = Setup::new(0xa1, 3, 0, 0, 1);

pub fn wait_for_the_driver(channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    let init = Init::new(own.find(INIT).expect("it is in the table"));
    let limit = soon();
    let is_done = |program: Program| program.name == DRIVER && program.starts == LIVES;
    while !init.programs().any(is_done) {
        assert!(now() < limit, "the driver does nothing");
        sleep(10 * MS);
    }
    assert_eq!(init.ask(requests::Request::Restart), Ok(requests::Answer::Done));
}

pub fn abuse(channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    let (starts, _) = request(&mut service_of(&own, COUNTER), &[ADD]).expect("it is there");
    let keyboard = Interface::open(&own).expect("it is there");
    look(&keyboard);
    if starts == LIVES {
        // Whoever started this will say when.
        while !matches!(Server::new(channel).wait(), Event::Finish) {}
        return;
    }
    if starts == 1 {
        ask_for_everything(&keyboard);
        // It has all the loans that it can, and the next ones have the same.
        read_keys(&own, keyboard);
    }
    log!("self-test: a driver that failed did not leave anything half done");
    wait_for_key(&keyboard, 3, 6);
    let keyboard = ask_and_never_read(&own, keyboard);
    look(&keyboard);
    log!("self-test: a driver that does not read what it asks for has to start again");
}

/// The door works, and the device behind it too.
fn look(keyboard: &Interface) {
    let what = keyboard.describe().expect("it is there");
    assert_eq!((what.identity.vendor, what.identity.model, what.identity.class), (0x0627, 1, 0x03_0101));
    let endpoints = what.endpoints.iter().flatten();
    assert!(endpoints.eq([&Endpoint { address: KEYS, kind: Kind::InterruptIn, max_packet: 8 }]));
    let mut letter = Letter::EMPTY;
    let reports = keyboard.control(ASK_REPORTS, &[], &mut letter).expect("it knows");
    // Generic desktop, keyboard (HID 1.11, appendix E.6).
    assert!(reports.starts_with(&[5, 1, 9, 6]), "{reports:?}");
    assert_eq!(keyboard.control(ASK_PROTOCOL, &[], &mut letter).map(<[u8]>::len), Ok(1));
}

fn ask_for_everything(keyboard: &Interface) {
    let mut letter = Letter::EMPTY;
    for (setup, why) in [
        (Setup::new(0x80, 6, 0x100, 0, 18), "what the device is"),
        (Setup::new(0x00, 5, 9, 0, 0), "another address"),
        (Setup::new(0x00, 9, 0, 0, 0), "no configuration"),
        (Setup::new(0x01, 11, 1, 0, 0), "other endpoints"),
        (Setup::new(0x02, 3, 0, KEYS as u16, 0), "an endpoint that does nothing"),
        (Setup::new(0x81, 6, 0x2200, 1, 256), "another interface"),
        (Setup::new(0x81, 6, 0x2200, 0, 2049), "too much"),
        (Setup::new(0xc1, 1, 0, 0, 8), "what only its maker knows"),
        (Setup::new(0x40, 1, 0, 0, 0), "the same, for the device"),
    ] {
        assert_eq!(keyboard.control(setup, &[], &mut letter), Err(Failure::Refused), "{why}");
    }
    // This one is for the interface, but there is no such thing.
    let nonsense = Setup::new(0xa1, 0x77, 0, 0, 4);
    assert_eq!(keyboard.control(nonsense, &[], &mut letter), Err(Failure::Device(Fault::Unable)));
    for address in [0, 1, 0x80, 0x82, 0xff] {
        keyboard.start_reading(address, &mut letter).expect("it listens");
        assert_eq!(next(keyboard, &mut letter), Data { address, answer: Answer::Refused });
    }
    // Anything else: the kinds of requests with other lengths, and things that nobody wants.
    for round in 0..200 {
        let event = create_event(0).map(Owned::new).expect("it fits");
        let bytes: &[u8] =
            [&[][..], &[0], &[1, 1], &[2, 1, 2], &[2; 74], &[3], &[3; 3], &[4], &[1]][round % 9];
        letter.write(bytes, &[event.get()][..usize::from(round % 9 == 8)]);
        if round % 2 == 0 {
            assert_eq!(send(keyboard.channel(), &letter), Ok(()));
        } else {
            assert_eq!(ask(keyboard.channel(), &mut letter, soon()), Ok(()));
            assert_eq!(Answer::read(letter.bytes()), Some(Answer::Refused), "round {round}");
        }
    }
    lend_everything(keyboard);
    look(keyboard);
    log!("self-test: a driver cannot ask for what is not of its interface");
}

fn lend_everything(keyboard: &Interface) {
    const PAGE: u64 = 4096;
    let refused: Result<u8, _> = Err(Failure::Refused);
    let memory = create_memory(4 * PAGE).map(Owned::new).expect("there is room");
    for count in [0, 5, 33, 255] {
        assert_eq!(keyboard.lend(memory.get(), count), refused, "{count} pages");
    }
    // Something that is not a memory, and one that this program can only read.
    let event = create_event(0).map(Owned::new).expect("there is room");
    let read = copy(memory.get(), Rights::READ.and(Rights::SEND)).map(Owned::new).expect("there is room");
    let mut letter = Letter::EMPTY;
    for wrong in [event, read] {
        Request::Lend(wrong.release(), 1).write(&mut letter);
        assert_eq!(ask(keyboard.channel(), &mut letter, soon()), Ok(()));
        assert_eq!(Answer::read(letter.bytes()), Some(Answer::Refused));
    }
    // As many as one can have, and many times, so none can be left behind.
    for _ in 0..20 {
        let loans = [(); MOST_OF_ONE].map(|()| keyboard.lend(memory.get(), 4).expect("there is room"));
        assert_eq!(keyboard.lend(memory.get(), 4), refused, "it has too many");
        for loan in loans {
            // A keyboard has nowhere to use it.
            let part = Part { address: KEYS, loan, offset: 0, len: 8 };
            assert_eq!(keyboard.transfer(part), Err(Failure::Refused));
            assert_eq!(keyboard.give_back(loan), Ok(()));
            assert_eq!(keyboard.give_back(loan), Err(Failure::Refused));
        }
    }
    assert_eq!(keyboard.start_again(), Ok(()), "there is nothing to do");
    // These are for whoever comes after it.
    (0..MOST_OF_ONE).for_each(|_| _ = keyboard.lend(memory.get(), 1).expect("there is room"));
}

/// What comes, and there is nothing else to wait for.
fn next<'a>(keyboard: &Interface, letter: &'a mut Letter) -> Data<'a> {
    wait_for(ConditionKind::MESSAGE, keyboard.channel(), soon()).expect("it comes");
    keyboard.take(letter).expect("it is there").expect("it has come")
}

/// Somebody presses it when this says so. `code` is what the keyboard calls it.
fn wait_for_key(keyboard: &Interface, number: u32, code: u8) {
    let mut letter = Letter::EMPTY;
    // It does not matter that it already waits.
    (0..2).for_each(|_| keyboard.start_reading(KEYS, &mut letter).expect("it listens"));
    log!("self-test: waiting for a key of USB, {number}");
    let answer = Answer::Done(&[0, 0, code, 0, 0, 0, 0, 0]);
    assert_eq!(next(keyboard, &mut letter), Data { address: KEYS, answer });
    // The key goes up, and nobody has asked for that yet.
    sleep(200 * MS);
    assert_eq!(keyboard.take(&mut letter), Ok(None));
    keyboard.start_reading(KEYS, &mut letter).expect("it listens");
    assert_eq!(next(keyboard, &mut letter), Data { address: KEYS, answer: Answer::Done(&[0; 8]) });
}

fn read_keys(own: &Own, keyboard: Interface) -> ! {
    wait_for_key(&keyboard, 1, 4);
    // Only the last one that comes through the door has the keyboard, and what the other one had asked for is not
    // for anybody.
    let mut letter = Letter::EMPTY;
    keyboard.start_reading(KEYS, &mut letter).expect("it listens");
    let other = Interface::open(own).expect("it is there");
    look(&other);
    lend_everything(&other);
    assert_eq!(wait_for(ConditionKind::CLOSED, keyboard.channel(), soon()), Ok(()));
    assert_eq!(keyboard.take(&mut letter), Err(Failure::Gone));
    wait_for_key(&other, 2, 5);
    log!("self-test: only one driver has a device");
    // It asks for several things, and does not wait for any.
    other.start_reading(KEYS, &mut letter).expect("it listens");
    for _ in 0..20 {
        Request::Control(ASK_REPORTS, &[]).write(&mut letter);
        send(other.channel(), &letter).expect("it listens");
    }
    fail(BY_MISTAKE)
}

/// What it has not read fills the channel, and then `usb` closes it, because a key does not fit.
fn ask_and_never_read(own: &Own, keyboard: Interface) -> Interface {
    let mut letter = Letter::EMPTY;
    let limit = after(5 * SECOND);
    let mut count = 0;
    while now() < limit && count < 1000 {
        match keyboard.start_reading(0x82, &mut letter) {
            Ok(()) => count += 1,
            // It has not read all of this yet.
            Err(Failure::Kernel(Error::FULL)) => sleep(MS),
            Err(failure) => panic!("{failure:?}"),
        }
    }
    assert_eq!(count, 1000, "it does not listen any more");
    // What it does not get is only a refusal, so it does not matter. But a key does.
    let key = |keyboard: &Interface, letter: &mut Letter| loop {
        match keyboard.start_reading(KEYS, letter) {
            Err(Failure::Kernel(Error::FULL)) => sleep(MS),
            result => return result.expect("it listens"),
        }
    };
    key(&keyboard, &mut letter);
    log!("self-test: waiting for a key of USB, 4");
    assert_eq!(wait_for(ConditionKind::CLOSED, keyboard.channel(), soon()), Ok(()));
    drop(keyboard);
    let keyboard = Interface::open(own).expect("it is there");
    look(&keyboard);
    // The key was lost, and now it goes up.
    key(&keyboard, &mut letter);
    assert_eq!(next(&keyboard, &mut letter), Data { address: KEYS, answer: Answer::Done(&[0; 8]) });
    keyboard
}
