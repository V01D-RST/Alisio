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

//! The controller of the keyboard, which also has a connector for a mouse.
//!
//! From "Keyboard and Auxiliary Device Controller" and "Keyboards" in the "IBM Personal System/2 Hardware
//! Interface Technical Reference - Common Interfaces", 84F9735, September 1991. Those of today only do what is
//! there, or a part of it, so this asks for as little as it can and goes on although the keyboard does not
//! answer to something.

use core::fmt;

use alisio_abi::program::Error;

use super::Lights;

/// Something that this has to be able to do with a controller, and with the time.
pub trait Ports {
    fn status(&mut self) -> Result<u8, Error>;
    fn read(&mut self) -> Result<u8, Error>;
    fn write(&mut self, byte: u8) -> Result<(), Error>;
    fn order(&mut self, command: u8) -> Result<(), Error>;
    /// Lets [`REST`] nanoseconds go by.
    fn rest(&mut self);
}

/// Between a look at the controller and the next one.
pub const REST: u64 = 500_000;
/// The keyboard has 20 ms to answer, and the controller needs less than that. They are often a program in
/// another chip.
const PATIENCE: u64 = 200_000_000;

// Bits of the status (figure 2).
const HAS_SOMETHING: u8 = 1 << 0;
const IS_BUSY: u8 = 1 << 1;
const IS_OF_MOUSE: u8 = 1 << 5;
const WAS_LATE: u8 = 1 << 6;
const WAS_DAMAGED: u8 = 1 << 7;

// Commands.
const READ_SETTINGS: u8 = 0x20;
const WRITE_SETTINGS: u8 = 0x60;
const DISABLE_MOUSE: u8 = 0xa7;
const DISABLE_KEYBOARD: u8 = 0xad;
const ENABLE_KEYBOARD: u8 = 0xae;

// Bits of the settings (figure 5).
const KEYBOARD_INTERRUPTS: u8 = 1 << 0;
const MOUSE_INTERRUPTS: u8 = 1 << 1;
const KEYBOARD_IS_OFF: u8 = 1 << 4;
const MOUSE_IS_OFF: u8 = 1 << 5;
const TRANSLATES: u8 = 1 << 6;

// Orders for the keyboard itself, and what it answers.
const SET_LIGHTS: u8 = 0xed;
const SEND_KEYS: u8 = 0xf4;
const UNDERSTOOD: u8 = 0xfa;
const REPEAT: u8 = 0xfe;

/// What comes when a byte was damaged.
const LOST: u8 = 0xff;

/// Why there is no keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// It does not do what it is told.
    NoController,
    /// It gives the codes as they come, and they are not those that [`super::codes`] knows.
    CannotTranslate,
    Kernel(Error),
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Self::Kernel(error)
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::NoController => write!(f, "there is nothing that behaves like its controller"),
            Self::CannotTranslate => write!(f, "its controller cannot give the codes of the first PCs"),
            Self::Kernel(error) => write!(f, "the kernel says {error:?}"),
        }
    }
}

pub struct Controller<P> {
    ports: P,
    /// What came while this waited for an answer, in order.
    waiting: [u8; 32],
    count: usize,
}

impl<P: Ports> Controller<P> {
    /// Makes it send the codes of the first PCs, with an interrupt for each one, whatever the firmware left
    /// there. Whoever listens to the interrupt can start to do it before or after.
    pub fn start(ports: P) -> Result<Self, Problem> {
        let mut new = Self { ports, waiting: [0; _], count: 0 };
        // With both of them silent, what comes is the answer to a command.
        new.order(DISABLE_KEYBOARD)?;
        new.order(DISABLE_MOUSE)?;
        new.forget_what_there_is()?;
        new.order(READ_SETTINGS)?;
        let settings = new.answer()?;
        // They are still silent, or a key could come before the next answer.
        let wanted = KEYBOARD_INTERRUPTS | KEYBOARD_IS_OFF | MOUSE_IS_OFF | TRANSLATES;
        let wanted = settings & !MOUSE_INTERRUPTS | wanted;
        new.order(WRITE_SETTINGS)?;
        new.write(wanted)?;
        new.order(READ_SETTINGS)?;
        if new.answer()? & TRANSLATES == 0 {
            return Err(Problem::CannotTranslate);
        }
        new.order(ENABLE_KEYBOARD)?;
        Ok(new)
    }

    /// Asks the keyboard to send what it has, and turns its lights on or off. Returns whether it answers.
    pub fn start_keyboard(&mut self, lights: Lights) -> Result<bool, Problem> {
        Ok(self.ask(SEND_KEYS)? && self.set_lights(lights)?)
    }

    /// Returns whether the keyboard answers.
    pub fn set_lights(&mut self, lights: Lights) -> Result<bool, Problem> {
        let lights = u8::from(lights.num) << 1 | u8::from(lights.caps) << 2;
        // If it does not understand the first one, the second one would be an order.
        Ok(self.ask(SET_LIGHTS)? && self.ask(lights)?)
    }

    /// The next code of the keyboard, if there is any.
    pub fn read(&mut self) -> Result<Option<u8>, Problem> {
        if self.count > 0 {
            let first = self.waiting[0];
            self.waiting.copy_within(1..self.count, 0);
            self.count -= 1;
            return Ok(Some(first));
        }
        self.read_now()
    }

    /// The same, from the controller.
    fn read_now(&mut self) -> Result<Option<u8>, Problem> {
        /// If it is always something else, this does not wait for ever.
        const MOST: usize = 16;
        for _ in 0..MOST {
            let status = self.ports.status()?;
            // It must not be read if there is nothing. All the bits are what there is where nobody answers.
            if status & HAS_SOMETHING == 0 || status == 0xff {
                return Ok(None);
            }
            let byte = self.ports.read()?;
            if status & IS_OF_MOUSE == 0 {
                let is_right = status & (WAS_LATE | WAS_DAMAGED) == 0;
                return Ok(Some(if is_right { byte } else { LOST }));
            }
        }
        Ok(None)
    }

    fn forget_what_there_is(&mut self) -> Result<(), Problem> {
        /// More than what the keyboard and the mouse remember.
        const MOST: usize = 256;
        for _ in 0..MOST {
            // Until it has read the last command, it could have more to give.
            self.wait_until_it_listens()?;
            if self.read_now()?.is_none() {
                return Ok(());
            }
        }
        Err(Problem::NoController)
    }

    /// What a command gives.
    fn answer(&mut self) -> Result<u8, Problem> {
        let answer = self.wait(|controller| controller.read_now())?;
        answer.ok_or(Problem::NoController)
    }

    /// Sends something to the keyboard. Returns whether it understands it.
    fn ask(&mut self, order: u8) -> Result<bool, Problem> {
        const TIMES: usize = 3;
        for _ in 0..TIMES {
            self.write(order)?;
            let answer = self.wait(|controller| {
                let Some(byte) = controller.read_now()? else { return Ok(None) };
                if [UNDERSTOOD, REPEAT].contains(&byte) {
                    return Ok(Some(byte));
                }
                // Somebody is typing.
                if let Some(place) = controller.waiting.get_mut(controller.count) {
                    *place = byte;
                    controller.count += 1;
                }
                Ok(None)
            })?;
            match answer {
                Some(REPEAT) => (),
                answer => return Ok(answer.is_some()),
            }
        }
        Ok(false)
    }

    fn order(&mut self, command: u8) -> Result<(), Problem> {
        self.wait_until_it_listens()?;
        Ok(self.ports.order(command)?)
    }

    fn write(&mut self, byte: u8) -> Result<(), Problem> {
        self.wait_until_it_listens()?;
        Ok(self.ports.write(byte)?)
    }

    fn wait_until_it_listens(&mut self) -> Result<(), Problem> {
        let is_free = |controller: &mut Self| Ok((controller.ports.status()? & IS_BUSY == 0).then_some(()));
        self.wait(is_free)?.ok_or(Problem::NoController)
    }

    /// Until `look` gives something, or it is too late.
    fn wait<T>(
        &mut self,
        mut look: impl FnMut(&mut Self) -> Result<Option<T>, Problem>,
    ) -> Result<Option<T>, Problem> {
        for _ in 0..PATIENCE / REST {
            if let Some(found) = look(self)? {
                return Ok(Some(found));
            }
            self.ports.rest();
        }
        look(self)
    }
}

#[cfg(test)]
mod tests;
