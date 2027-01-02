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

//! The console: what a program needs to use it, and what the service that takes care of it understands
//! (docs/adr/0016).
//!
//! What a program writes is after all the rest, together with the lines of the log. If it wants to read, it
//! gets a whole line when somebody ends it, and until then it can be changed. With several programs that read,
//! each line is for the one that has been waiting the longest.
//!
//! The drivers of the keyboards are clients too. They only say which keys go up and down.

use alisio_abi::program::*;

use crate::doors::{Failure, Service};
use crate::keyboard::{Change, Key, Lights};
use crate::names::Name;
use crate::server::Client;

pub mod desk;
pub mod line;
pub mod screen;
pub mod service;
pub mod spanish;
pub mod typing;

/// The name of the [`doors`](crate::doors) to this service.
pub const CONSOLE: Name = Name::new("console");
/// Who drives the keyboard that is not connected through USB.
pub const KEYBOARD: Name = Name::new("keyboard");
/// Who drives each one of the others. If there are several, they have a number too.
pub const USB_KEYBOARD: Name = Name::new("usb-keyboard");

/// Whether it can say that somebody presses a key.
fn is_keyboard(client: Client) -> bool {
    client.introduced_by.is_none() && (client.name == KEYBOARD || client.name.is_one_of(USB_KEYBOARD))
}

/// The longest text that can be shown before what somebody types, in bytes.
pub const LONGEST_PROMPT: usize = 128;

/// What the service can be asked for. The answer starts with [`DONE`], or it is [`REFUSED`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request<'a> {
    /// Show this after what there is.
    Write(&'a str),
    /// Show this, and answer with the line that somebody types.
    Read(&'a str),
    /// These keys have changed. The answer has the [`Lights`].
    Keys(Keys<'a>),
}

pub const DONE: u8 = 0;
pub const REFUSED: u8 = 1;

/// Some [`Change`]s in a message: for each one, the key and whether it is down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keys<'a>(&'a [[u8; 2]]);

impl Keys<'_> {
    pub fn changes(&self) -> impl Iterator<Item = Change> {
        self.0.iter().map(|&[key, is_down]| Change { key: Key(key), is_down: is_down != 0 })
    }
}

/// How many [`Change`]s fit in a message.
pub const MOST_CHANGES: usize = 64;

impl<'a> Request<'a> {
    const WRITE: u8 = 1;
    const READ: u8 = 2;
    const KEYS: u8 = 3;
    /// The longest text, in bytes.
    const LONGEST: usize = Letter::MAX_LEN - 1;

    fn write(self, letter: &mut Letter) {
        let (kind, rest) = match self {
            Self::Write(text) => (Self::WRITE, text.as_bytes()),
            Self::Read(prompt) => (Self::READ, prompt.as_bytes()),
            Self::Keys(Keys(keys)) => (Self::KEYS, keys.as_flattened()),
        };
        letter.write(&[kind], &[]);
        letter.bytes[1..=rest.len()].copy_from_slice(rest);
        letter.len += rest.len() as u32;
    }

    pub fn read(letter: &'a Letter) -> Option<Self> {
        let (kind, rest) = letter.bytes().split_first().filter(|_| letter.handles().is_empty())?;
        match *kind {
            Self::WRITE => str::from_utf8(rest).ok().map(Self::Write),
            Self::READ if rest.len() <= LONGEST_PROMPT => str::from_utf8(rest).ok().map(Self::Read),
            Self::KEYS => {
                let (keys, []) = rest.as_chunks() else { return None };
                let is_right = keys.len() <= MOST_CHANGES && keys.iter().all(|[_, is_down]| *is_down <= 1);
                is_right.then_some(Self::Keys(Keys(keys)))
            }
            _ => None,
        }
    }
}

/// The console, for a program that can use it.
#[derive(Debug)]
pub struct Console(Service);

impl Console {
    /// `door` is what the program has got with the name [`CONSOLE`].
    pub fn new(door: Handle) -> Self {
        Self(Service::new(door))
    }

    /// Shows a text, and gives control back when it is there.
    pub fn write(&mut self, text: &str, limit: u64) -> Result<(), Failure> {
        let mut rest = text;
        while !rest.is_empty() {
            let part;
            (part, rest) = rest.split_at(rest.floor_char_boundary(Request::LONGEST));
            self.ask(Request::Write(part), &mut Letter::EMPTY.clone(), limit)?;
        }
        Ok(())
    }

    /// Shows a text of [`LONGEST_PROMPT`] at most, and waits until somebody types a line, which this leaves in
    /// that letter.
    pub fn read<'a>(&mut self, prompt: &str, letter: &'a mut Letter, limit: u64) -> Result<&'a str, Failure> {
        // If the console fails, there is another one, until there is none.
        let result = loop {
            match self.ask(Request::Read(prompt), letter, limit) {
                Err(Failure::Lost) => (),
                result => break result,
            }
        };
        if result.is_err() {
            // Otherwise, it would still be waiting for a line.
            self.0.disconnect();
        }
        result?;
        str::from_utf8(&letter.bytes()[1..]).map_err(|_| Failure::Refused)
    }

    /// For the driver of a keyboard: says what somebody has done, [`MOST_CHANGES`] at most. Gives which lights
    /// must be on.
    pub fn press(&mut self, changes: &[Change], limit: u64) -> Result<Lights, Failure> {
        let mut keys = [[0; 2]; MOST_CHANGES];
        for (place, change) in keys.iter_mut().zip(changes) {
            *place = [change.key.0, change.is_down.into()];
        }
        let mut letter = Letter::EMPTY;
        self.ask(Request::Keys(Keys(&keys[..changes.len()])), &mut letter, limit)?;
        letter.bytes().get(1).map(|lights| Lights::from_byte(*lights)).ok_or(Failure::Refused)
    }

    fn ask(&mut self, request: Request, letter: &mut Letter, limit: u64) -> Result<(), Failure> {
        let mut result = Err(Failure::Lost);
        // Something that is there twice is better than something that is not there. More times, it could be
        // this what makes it fail.
        for _ in 0..2 {
            request.write(letter);
            result = self.0.ask(letter, limit);
            if result != Err(Failure::Lost) {
                break;
            }
        }
        result?;
        if letter.bytes().first() == Some(&DONE) { Ok(()) } else { Err(Failure::Refused) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_understood_at_the_other_side() {
        let longest = "a".repeat(Request::LONGEST);
        let prompt = "p".repeat(LONGEST_PROMPT);
        let keys = [[4, 1], [4, 0], [0xff, 1]];
        for request in [
            Request::Write(""),
            Request::Write("ñandú\n"),
            Request::Write(&longest),
            Request::Read(""),
            Request::Read(&prompt),
            Request::Keys(Keys(&[])),
            Request::Keys(Keys(&keys)),
            Request::Keys(Keys(&[[7, 0]; MOST_CHANGES])),
        ] {
            let mut letter = Letter::EMPTY;
            request.write(&mut letter);
            assert_eq!(Request::read(&letter), Some(request));
        }
        let down = |key, is_down| Change { key: Key(key), is_down };
        let changes: Vec<_> = Keys(&keys).changes().collect();
        assert_eq!(changes, [down(4, true), down(4, false), down(0xff, true)]);
    }

    #[test]
    fn only_a_keyboard_can_type() {
        let client = |name| Client { name: Name::new(name), introduced_by: None };
        for name in ["keyboard", "usb-keyboard", "usb-keyboard-2", "usb-keyboard-13"] {
            assert!(is_keyboard(client(name)), "{name}");
            let introduced_by = Some(Name::new("shell"));
            assert!(!is_keyboard(Client { introduced_by, ..client(name) }), "anybody can have any name");
        }
        for name in ["shell", "keyboard-2", "usb-keyboard-1", "usb-keyboards", "usb-keyboard-", "usb", "log"]
        {
            assert!(!is_keyboard(client(name)), "{name}");
        }
    }

    #[test]
    fn what_a_client_should_not_send_is_refused() {
        let with = |bytes: &[u8], handles: &[Handle]| {
            let mut letter = Letter::EMPTY;
            letter.write(bytes, handles);
            Request::read(&letter).is_some()
        };
        assert!(with(&[1, b'a'], &[]) && with(&[2, b'a'], &[]) && with(&[3, 4, 1], &[]));
        assert!(!with(&[1, b'a'], &[Handle(1)]), "nobody wants that object");
        for wrong in [&[][..], &[0], &[4], &[1, 0xff], &[2, 0xff], &[3, 4], &[3, 4, 2], &[3, 4, 1, 5]] {
            assert!(!with(wrong, &[]), "{wrong:?}");
        }
        assert!(!with(&[2; LONGEST_PROMPT + 2], &[]), "too long");
        assert!(!with(&[&[3][..], &[4, 1].repeat(MOST_CHANGES + 1)].concat(), &[]), "too many");
    }
}
