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

//! Programs that read what somebody types, and others that make it difficult.

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{DEVICE, LOG_SERVICE, Own, receive_own};
use system::console::desk::Memory;
use system::console::service::Waiting;
use system::console::{CONSOLE, Console, DONE, KEYBOARD, LONGEST_PROMPT, REFUSED, service};
use system::devices::{Device, Which};
use system::doors::{Failure, connect};
use system::keyboard::controller::Ports;
use system::keyboard::driver::{self, Pc};
use system::keyboard::{Change, Key};
use system::log;
use system::log::follow::Follower;
use system::manager::table::Entry;
use system::messages::{answer, create_channel, receive, send};
use system::names::Name;
use system::objects::Owned;
use system::server::{Event, Server};
use system::threads::{self, Team};
use system::waits::{after, now, on};

use crate::services::{self, BY_MISTAKE, fail, once, service, service_of};
use crate::team::{MS, SECOND, soon};

/// Reads several lines, and leaves something on the screen for a picture.
pub const READS_LINES: u64 = CHILDREN + 33;
/// Sends what it should not to the console.
pub const LIES_TO_THE_CONSOLE: u64 = CHILDREN + 34;
/// A console that fails if somebody writes [`FAIL`].
pub const FRAGILE_CONSOLE: u64 = CHILDREN + 35;
/// The driver of a keyboard that fails with one of the keys, and leaves an order half done.
pub const FRAGILE_KEYBOARD: u64 = CHILDREN + 36;
/// Reads lines, although all the others fail.
pub const READS_AFTER_FAILURES: u64 = CHILDREN + 37;

const READER: Name = Name::new("reader");
const LIAR: Name = Name::new("liar");

const SCREEN: Which = Which::Model { vendor: built_in::VENDOR, model: built_in::SCREEN };
const PC_KEYBOARD: Which = Which::Model { vendor: built_in::VENDOR, model: built_in::KEYBOARD };

/// The same services as in the published system.
pub const TYPING: &[Entry] = &[
    services::LOG,
    Entry { program: "console", drives: Some(SCREEN), ..service(CONSOLE, 0, &[LOG_SERVICE]) },
    Entry { program: "keyboard", drives: Some(PC_KEYBOARD), ..service(KEYBOARD, 0, &[LOG_SERVICE, CONSOLE]) },
    once(READER, READS_LINES, &[LOG_SERVICE, CONSOLE]),
    once(LIAR, LIES_TO_THE_CONSOLE, &[LOG_SERVICE, CONSOLE]),
];

pub const FRAGILE: &[Entry] = &[
    services::LOG,
    Entry { drives: Some(SCREEN), ..service(CONSOLE, FRAGILE_CONSOLE, &[LOG_SERVICE]) },
    Entry { drives: Some(PC_KEYBOARD), ..service(KEYBOARD, FRAGILE_KEYBOARD, &[LOG_SERVICE, CONSOLE]) },
    once(READER, READS_AFTER_FAILURES, &[LOG_SERVICE, CONSOLE]),
];

pub fn be_one(what: u64, channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    match what {
        READS_LINES => read_lines(&own),
        LIES_TO_THE_CONSOLE => lie(&own),
        FRAGILE_CONSOLE => serve_until_it_fails(&own, channel),
        FRAGILE_KEYBOARD => drive_until_it_fails(&own, channel),
        _ => read_after_failures(&own),
    }
}

fn console_of(own: &Own) -> Console {
    Console::new(own.find(CONSOLE).expect("it is in the table"))
}

/// Whoever types does it when this says so, and then the line is in the log for whoever looks.
fn read_and_tell(console: &mut Console, prompt: &str, number: u64) {
    log!("self-test: waiting for answer {number}");
    let mut letter = Letter::EMPTY;
    let line = console.read(prompt, &mut letter, soon()).expect("somebody types");
    log!("self-test: answer {number} is «{line}»");
}

const PICTURE: &str = "self-test: waiting for a picture of the screen";

fn read_lines(own: &Own) {
    let mut console = console_of(own);
    console.write("What is this?\n", soon()).expect("there is a console");
    (1..=4).for_each(|number| read_and_tell(&mut console, "¿Qué es? ", number));
    // Nobody ends this one, and it is still there afterwards.
    log!("self-test: waiting for half a line");
    let mut letter = Letter::EMPTY;
    let half = console.read("a part: ", &mut letter, after(3 * SECOND));
    assert_eq!(half, Err(Failure::Kernel(Error::TIMED_OUT)));
    log!("{PICTURE}");
    console.write("The end is\nmissing: ", soon()).expect("there is a console");
    let half = console.read("and here ", &mut letter, after(3 * SECOND));
    assert_eq!(half, Err(Failure::Kernel(Error::TIMED_OUT)));
}

fn lie(own: &Own) {
    let door = own.find(CONSOLE).expect("it is in the table");
    let mut console = console_of(own);
    let enter = [true, false].map(|is_down| Change { key: Key::ENTER, is_down });
    let mut service = service_of(own, CONSOLE);
    let mut refuse = |bytes: &[u8]| {
        let mut letter = Letter::EMPTY;
        letter.write(bytes, &[]);
        service.ask(&mut letter, soon()).map(|()| letter.bytes() == [REFUSED])
    };
    for _ in 0..50 {
        assert_eq!(console.press(&enter, soon()), Err(Failure::Refused), "it is not a keyboard");
        for wrong in [&[][..], &[0], &[1, 0xff], &[3, 4], &[9; 100], &[2; LONGEST_PROMPT + 2]] {
            assert_eq!(refuse(wrong), Ok(true), "{wrong:?}");
        }
    }
    // While this one waits, it cannot ask for another line in the same connection. And if it goes away, the
    // line is for the others.
    let connections = [(); 3].map(|()| connect(door, soon()).expect("there is a console"));
    let mut letter = Letter::EMPTY;
    letter.write(&[2, b'?'], &[]);
    let limit = after(SECOND);
    let mut sent = 0;
    while now() < limit {
        // Nobody waits for the answers to these.
        for connection in &connections {
            sent += u32::from(send(connection.get(), &letter).is_ok());
        }
    }
    drop(connections);
    assert!(sent > 200, "only {sent}");
    for _ in 0..3 {
        let result = console.read("a liar: ", &mut letter, after(MS));
        assert_eq!(result, Err(Failure::Kernel(Error::TIMED_OUT)));
    }
    let mut long = [b'l'; 5000];
    long[4999] = b'\n';
    let long = str::from_utf8(&long).expect("they are letters");
    console.write(long, soon()).expect("it goes in several messages");
    log!("self-test: the console did not believe a liar");
}

/// What the console that fails is asked for, besides the rest.
const FAIL: &[u8] = b"fail";

fn serve_until_it_fails(own: &Own, channel: Handle) {
    static mut MEMORY: Memory<Waiting> = Memory::EMPTY;
    let memory = &raw mut MEMORY;
    // SAFETY: this runs once, so there is no other reference.
    let mut desk = service::open(own, unsafe { &mut *memory }).expect("there is a screen");
    let mut log = Follower::new(own.find(LOG_SERVICE).expect("it is in the table"));
    let mut server = Server::new(channel);
    loop {
        desk.show();
        let more = log.channel().map(|channel| on(ConditionKind::MESSAGE, channel));
        match server.wait_or(more) {
            Event::Own => _ = log.read(|text| desk.write_log(text)),
            Event::Request(..) if server.letter.bytes() == FAIL => fail(BY_MISTAKE),
            Event::Request(client, reply) => service::attend(&mut desk, &mut server, client, reply),
            Event::Closed(client) => desk.close(client.number()),
            Event::Opened(_) => (),
            Event::Finish => return,
        }
    }
}

/// Those of the keyboard, until somebody presses F12. Tells what the keyboard has to do with its lights.
struct Fragile<'a> {
    ports: Pc<'a>,
    is_about_lights: bool,
}

/// The keyboard waits for what comes after this order.
const SET_LIGHTS: u8 = 0xed;

impl Ports for Fragile<'_> {
    fn status(&mut self) -> Result<u8, Error> {
        self.ports.status()
    }

    fn read(&mut self) -> Result<u8, Error> {
        const F12: u8 = 0x58;
        let code = self.ports.read()?;
        if code == F12 {
            self.ports.write(SET_LIGHTS)?;
            fail(BY_MISTAKE);
        }
        Ok(code)
    }

    fn write(&mut self, byte: u8) -> Result<(), Error> {
        if core::mem::replace(&mut self.is_about_lights, byte == SET_LIGHTS) {
            log!("self-test: the lights are {byte:03b}");
        }
        self.ports.write(byte)
    }

    fn order(&mut self, command: u8) -> Result<(), Error> {
        self.ports.order(command)
    }

    fn rest(&mut self) {
        self.ports.rest();
    }
}

fn drive_until_it_fails(own: &Own, channel: Handle) {
    let [device, console] = [DEVICE, CONSOLE].map(|name| own.find(name).expect("it is in the table"));
    let device = Device::drive(device).expect("nobody else has it");
    let ports = Fragile { ports: Pc(&device), is_about_lights: false };
    driver::run(ports, &device, console, channel).expect("the keyboard works");
}

/// What a program does if its console fails each time that it asks for something. Here, this is the console.
fn insist(own: &Own) {
    let [door, side] = create_channel().expect("there is memory").map(Owned::new);
    let ask_for_everything = |own: threads::Own| {
        let mut console = Console::new(Handle(own.number as u32));
        let mut letter = Letter::EMPTY;
        assert_eq!(console.read("", &mut letter, soon()), Ok("a line"));
        // It could be this what makes it fail, so it only tries twice.
        assert_eq!(console.write("text", soon()), Err(Failure::Lost));
        let late = console.read("", &mut letter, after(100 * MS));
        assert_eq!(late, Err(Failure::Kernel(Error::TIMED_OUT)));
        assert_eq!(console.write("text", soon()), Ok(()));
    };
    let mut team = Team::new(own.process, own.space, 1);
    team.start(ask_for_everything, door.get().0.into());

    let mut letter = Letter::EMPTY;
    let mut open = || {
        receive(side.get(), &mut letter, soon()).expect("there is another connection");
        Owned::new(letter.handles()[0])
    };
    let mut request = Letter::EMPTY;
    let mut take = |connection: &Owned, expected: &[u8]| {
        let reply = receive(connection.get(), &mut request, soon()).expect("it asks for something");
        assert_eq!(request.bytes(), expected);
        Owned::new(reply.expect("it waits for the answer"))
    };
    let finish = |reply: Owned, bytes: &[u8]| {
        let mut letter = Letter::EMPTY;
        letter.write(bytes, &[]);
        answer(reply.release(), &letter).expect("it is waiting");
    };
    let (read, write) = (&[2][..], &b"\x01text"[..]);
    for _ in 0..5 {
        take(&open(), read);
    }
    let connection = open();
    finish(take(&connection, read), b"\0a line");
    take(&connection, write);
    drop(connection);
    take(&open(), write);
    // Nobody wants that line any more, and the console has to know.
    let connection = open();
    let _reply = take(&connection, read);
    assert_eq!(receive(connection.get(), &mut Letter::EMPTY.clone(), soon()), Err(Error::CLOSED));
    finish(take(&open(), write), &[DONE]);
}

fn read_after_failures(own: &Own) {
    insist(own);
    let mut console = console_of(own);
    read_and_tell(&mut console, "before: ", 1);
    // The keyboard fails, and the next one knows about Caps Lock. The console does not lose what there was.
    read_and_tell(&mut console, "after: ", 2);
    let mut letter = Letter::EMPTY;
    letter.write(FAIL, &[]);
    assert_eq!(service_of(own, CONSOLE).ask(&mut letter, soon()), Err(Failure::Lost));
    // The keyboard has to find the new console.
    read_and_tell(&mut console, "again: ", 3);
    log!("{PICTURE}");
    let half = console.read("the last one: ", &mut letter, after(3 * SECOND));
    assert_eq!(half, Err(Failure::Kernel(Error::TIMED_OUT)));
}
