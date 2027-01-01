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

//! From the controller of a keyboard to the console.

use alisio_abi::program::*;

use super::codes::Decoder;
use super::controller::{Controller, Ports, Problem, REST};
use super::{Change, Key, Lights};
use crate::console::{Console, MOST_CHANGES};
use crate::devices::Device;
use crate::log;
use crate::server::{Event, Server};
use crate::waits::{after, on, wait_any};

/// Tells the console which keys go up and down, until somebody asks the program to finish. `ports` are those
/// of the device, and `channel` is the one that the program started with.
pub fn run(ports: impl Ports, device: &Device, console: Handle, channel: Handle) -> Result<(), Problem> {
    let mut controller = Controller::start(ports)?;
    // From here on, it interrupts for each code.
    let interrupt = device.listen(0)?;
    let (mut decoder, mut keys) = (Decoder::default(), Keys::new(Console::new(console)));
    let mut lights = keys.send(Lights::default());
    if !controller.start_keyboard(lights)? {
        log!("the keyboard does not answer, but it may work");
    }
    // Whoever tests this waits for it.
    log!("ready");
    let mut server = Server::new(channel);
    loop {
        while !keys.are_too_many()
            && let Some(code) = controller.read()?
        {
            decoder.add(code).into_iter().for_each(|change| keys.add(change));
        }
        if !keys.are_none() {
            let wanted = keys.send(lights);
            if wanted != lights {
                lights = wanted;
                controller.set_lights(lights)?;
            }
            // Something may have come meanwhile, and nothing would tell.
            continue;
        }
        if let Event::Finish = server.wait_or(Some(on(ConditionKind::ACTIVE, interrupt.get()))) {
            return Ok(());
        }
    }
}

/// The keys that the console does not know yet.
pub(super) struct Keys {
    console: Console,
    changes: [Change; MOST_CHANGES],
    count: usize,
}

impl Keys {
    pub fn new(console: Console) -> Self {
        let nothing = Change { key: Key::LOST, is_down: true };
        Self { console, changes: [nothing; _], count: 0 }
    }

    pub fn are_none(&self) -> bool {
        self.count == 0
    }

    fn are_too_many(&self) -> bool {
        self.count == MOST_CHANGES
    }

    /// There must be room for it.
    pub fn add(&mut self, change: Change) {
        self.changes[self.count] = change;
        self.count += 1;
    }

    /// Tells the console, and gives the lights that it wants: those that there are if it says nothing. In that
    /// case, what somebody has typed goes nowhere.
    pub fn send(&mut self, lights: Lights) -> Lights {
        /// If the console has more to do, these keys wait there.
        const LONGEST_WAIT: u64 = 1_000_000_000;
        let changes = &self.changes[..self.count];
        self.count = 0;
        self.console.press(changes, after(LONGEST_WAIT)).unwrap_or(lights)
    }
}

/// The ports of the controller, through the kernel.
pub struct Pc<'a>(pub &'a Device);

impl Ports for Pc<'_> {
    fn status(&mut self) -> Result<u8, Error> {
        self.0.read_port(built_in::COMMAND)
    }

    fn read(&mut self) -> Result<u8, Error> {
        self.0.read_port(built_in::DATA)
    }

    fn write(&mut self, byte: u8) -> Result<(), Error> {
        self.0.write_port(built_in::DATA, byte)
    }

    fn order(&mut self, command: u8) -> Result<(), Error> {
        self.0.write_port(built_in::COMMAND, command)
    }

    fn rest(&mut self) {
        _ = wait_any(&[], after(REST));
    }
}
