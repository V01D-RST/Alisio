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

//! What the service of the console does with what others ask for.

use alisio_abi::program::*;
use alisio_text::terminal::Canvas;

use super::desk::{Desk, Memory, Reply};
use super::line::LONGEST;
use super::screen::Screen;
use super::{DONE, REFUSED, Request, is_keyboard};
use crate::birth::{DEVICE, Own};
use crate::log;
use crate::messages::answer;
use crate::objects::Owned;
use crate::server::{Connection, Server};

/// Nothing else in that program uses these addresses.
const SCREEN: u64 = 0x1_0000_0000;

/// With the screen that the program has got.
pub fn open<'a>(own: &Own, memory: &'a mut Memory<Waiting>) -> Option<Desk<'a, Screen, Waiting>> {
    let device = own.find(DEVICE).expect("it is in the table");
    let screen = Screen::drive(device, own.space, SCREEN);
    let screen = screen.inspect_err(|error| log!("nobody can draw on the screen: the kernel says {error:?}"));
    let desk = Desk::new(screen.ok()?, memory);
    if desk.is_none() {
        log!("the screen is too small");
    }
    desk
}

/// The request is the last one of the server.
pub fn attend<C: Canvas>(
    desk: &mut Desk<C, Waiting>,
    server: &mut Server,
    client: Connection,
    reply: Option<Owned>,
) {
    let lights;
    let result: &[u8] = match Request::read(&server.letter) {
        Some(Request::Write(text)) => {
            desk.write(text);
            &[DONE]
        }
        Some(Request::Read(prompt)) => {
            // Without somebody who waits for it, a line would be lost. And whoever cannot have one sees that
            // nobody is going to answer.
            if let Some(reply) = reply {
                desk.read(client.number(), prompt, Waiting(reply));
            }
            return;
        }
        Some(Request::Keys(keys)) if is_keyboard(server.client(client)) => {
            lights = [DONE, desk.press(client.number(), keys.changes()).to_byte()];
            &lights
        }
        Some(Request::Keys(_)) | None => &[REFUSED],
    };
    server.answer(reply, result);
}

/// A program that waits for a line.
pub struct Waiting(Owned);

impl Reply for Waiting {
    fn give(self, line: &[char]) -> bool {
        const { assert!(char::MAX_LEN_UTF8 * LONGEST < Letter::MAX_LEN, "it would not fit") };
        let mut letter = Letter::EMPTY;
        letter.write(&[DONE], &[]);
        for character in line {
            let place = &mut letter.bytes[letter.len as usize..];
            letter.len += character.encode_utf8(place).len() as u32;
        }
        let is_there = answer(self.0.get(), &letter).is_ok();
        if is_there {
            self.0.release();
        }
        is_there
    }
}
