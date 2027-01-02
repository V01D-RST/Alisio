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

//! From a USB keyboard to the console. "HID" is the "Device Class Definition for Human Interface Devices (HID)",
//! version 1.11.

use core::fmt;

use alisio_abi::program::*;

use super::Lights;
use super::boot::{self, Keyboard};
use super::driver::Keys;
use crate::birth::Own;
use crate::console::{CONSOLE, Console, MOST_CHANGES};
use crate::log;
use crate::server::{Event, Server};
use crate::usb::blocks::Setup;
use crate::usb::contexts::Kind;
use crate::usb::door::{Answer, Data, Failure, Interface};
use crate::waits::{after, now, on, wait_any};

const _: () = assert!(boot::MOST_CHANGES < MOST_CHANGES, "a report would not fit in a message");

/// Why the keyboard does not work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// It says that it is a keyboard, but nothing can come from there.
    HasNoKeys,
    Usb(Failure),
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self::Usb(failure)
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::HasNoKeys => write!(f, "it has nowhere to say which keys are down"),
            Self::Usb(failure) => write!(f, "{failure:?}"),
        }
    }
}

/// A request for the interface with that number (HID, section 7.2).
fn setup(request: u8, value: u16, number: u8, len: u16) -> Setup {
    Setup::new(0x21, request, value, number.into(), len)
}

const SET_REPORT: u8 = 0x09;
const SET_IDLE: u8 = 0x0a;
const SET_PROTOCOL: u8 = 0x0b;
/// The kind of the report, which is what the keyboard shows.
const OUTPUT: u16 = 2 << 8;

/// Tells the console which keys go up and down, until somebody asks the program to finish. `channel` is the one
/// that it started with.
pub fn run(own: &Own, channel: Handle) -> Result<(), Problem> {
    /// After as many failures in a row, it is better to start again.
    const PATIENCE: u32 = 5;
    const REST: u64 = 100_000_000;

    let console = own.find(CONSOLE).expect("it is in the table");
    let interface = Interface::open(own)?;
    let description = interface.describe()?;
    let has_keys = |kind, max_packet| kind == Kind::InterruptIn && usize::from(max_packet) >= boot::LEN;
    let mut endpoints = description.endpoints.into_iter().flatten();
    let keys = endpoints.find(|endpoint| has_keys(endpoint.kind, endpoint.max_packet));
    let address = keys.ok_or(Problem::HasNoKeys)?.address;

    let mut letter = Letter::EMPTY;
    // Until it is told, it talks as its maker wants (HID, section 7.2.6).
    interface.control(setup(SET_PROTOCOL, 0, description.number, 0), &[], &mut letter)?;
    // It only has to talk when something changes. If it does not know how to do that, it says the same many
    // times, and nobody notices.
    match interface.control(setup(SET_IDLE, 0, description.number, 0), &[], &mut letter) {
        Ok(_) | Err(Failure::Device(_)) => (),
        Err(failure) => return Err(failure.into()),
    }
    let mut set_lights = |lights: Lights| {
        let setup = setup(SET_REPORT, OUTPUT, description.number, 1);
        match interface.control(setup, &[lights.to_byte()], &mut letter) {
            Ok(_) => Ok(()),
            Err(Failure::Device(fault)) => {
                log!("its lights do not change: {fault:?}");
                Ok(())
            }
            Err(failure) => Err(failure),
        }
    };
    let (mut keyboard, mut keys) = (Keyboard::default(), Keys::new(Console::new(console)));
    let mut lights = keys.send(Lights::default());
    set_lights(lights)?;

    let mut letter = Letter::EMPTY;
    interface.start_reading(address, &mut letter)?;
    // Whoever tests this waits for it.
    log!("ready");
    let mut server = Server::new(channel);
    let mut failures = 0;
    loop {
        match server.wait_until(Some(on(ConditionKind::MESSAGE, interface.channel())), keyboard.next_repeat())
        {
            Some(Event::Finish) => return Ok(()),
            Some(Event::Own) => match interface.take(&mut letter)?.map(|Data { answer, .. }| answer) {
                Some(Answer::Done(report)) => {
                    failures = 0;
                    keyboard.read(report, now(), |change| keys.add(change));
                    // Before telling the console, which can take longer than somebody to press another key.
                    interface.start_reading(address, &mut letter)?;
                }
                Some(Answer::Failed(fault)) => {
                    failures += 1;
                    if failures == PATIENCE {
                        return Err(Failure::Device(fault).into());
                    }
                    _ = wait_any(&[], after(REST));
                    interface.start_reading(address, &mut letter)?;
                }
                Some(Answer::Refused) => return Err(Failure::Refused.into()),
                None => (),
            },
            Some(_) => (),
            None => keyboard.repeat(now()).into_iter().for_each(|change| keys.add(change)),
        }
        if !keys.are_none() {
            let wanted = keys.send(lights);
            if wanted != lights {
                lights = wanted;
                set_lights(lights)?;
            }
        }
    }
}
