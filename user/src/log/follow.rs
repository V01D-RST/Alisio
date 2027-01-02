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

//! Whoever shows the log to a person, or saves it, sees each line when it is written.
//!
//! It asks for what comes after some position, and the service sends it when there is something, once for each
//! time. So a slow one never has more than a piece on its way, and nobody waits for it.

use alisio_abi::program::*;

use super::{Request, read_from};
use crate::console::CONSOLE;
use crate::doors::connect;
use crate::messages::{receive, send};
use crate::names::Name;
use crate::objects::Owned;
use crate::server::{Connection, Server};
use crate::waits::wait_for;

/// Who saves the log.
pub const LOG_SAVER: Name = Name::new("log-saver");
/// The only ones that can: there is what every program says.
const FOLLOWERS: [Name; 2] = [CONSOLE, LOG_SAVER];

/// For the service: which of [`FOLLOWERS`] waits for what comes next, and from where. If one asks twice, only the
/// last time counts.
#[derive(Debug, Default)]
pub struct Followed([Option<(Connection, u64)>; FOLLOWERS.len()]);

impl Followed {
    /// Somebody has asked for that. Returns whether they can.
    pub fn add(&mut self, server: &Server, who: Connection, from: u64) -> bool {
        let client = server.client(who);
        let place = FOLLOWERS.iter().zip(&mut self.0).find(|(name, _)| client.is(**name));
        place.map(|(_, place)| *place = Some((who, from))).is_some()
    }

    /// Sends what there is, if there is something. [`NEWS`](crate::birth::NEWS) tells the service that the first
    /// program has written something, but nothing tells what the kernel writes by itself: that has to wait until
    /// a program says something.
    pub fn send(&mut self, server: &Server, machine: Handle) {
        for place in &mut self.0 {
            // Somebody who is not there does not wait for anything.
            place.take_if(|(who, from)| {
                server.channel(*who).is_none_or(|channel| send_piece(channel, machine, *from))
            });
        }
    }
}

/// Returns whether there was something.
fn send_piece(channel: Handle, machine: Handle, from: u64) -> bool {
    let mut text = [0; LOG_PIECE as usize];
    let Ok((start, len @ 1..)) = read_from(machine, from, &mut text) else { return false };
    let mut letter = Letter::EMPTY;
    write_piece(&mut letter, start, &text[..len]);
    // Whoever does not get it does not follow this any more.
    _ = send(channel, &letter);
    true
}

/// What the service sends: where it starts, and the text.
fn write_piece(letter: &mut Letter, start: u64, text: &[u8]) {
    letter.write(&start.to_le_bytes(), &[]);
    letter.bytes[8..][..text.len()].copy_from_slice(text);
    letter.len += text.len() as u32;
}

fn read_piece(letter: &Letter) -> Option<(u64, &[u8])> {
    letter.bytes().split_first_chunk().map(|(start, text)| (u64::from_le_bytes(*start), text))
}

/// Without the line at the end that is cut, which comes later, all of it.
fn whole_lines(text: &[u8]) -> &[u8] {
    let end = text.iter().rposition(|byte| *byte == b'\n').map_or(text.len(), |last| last + 1);
    &text[..end]
}

/// Gives the text to `tell`, except the last character if it is cut, and returns how many bytes that is. There
/// is a `?` in the place of anything else that is not text.
fn tell_whole_characters(text: &[u8], mut tell: impl FnMut(&str)) -> usize {
    let mut told = 0;
    for chunk in text.utf8_chunks() {
        tell(chunk.valid());
        told += chunk.valid().len();
        let is_cut = told + chunk.invalid().len() == text.len()
            && str::from_utf8(chunk.invalid()).is_err_and(|error| error.error_len().is_none());
        // If there is nothing else, it will always be cut.
        if is_cut && told > 0 {
            break;
        }
        if !chunk.invalid().is_empty() {
            tell("?");
            told += chunk.invalid().len();
        }
    }
    told
}

/// Follows the log through the door of the service. If the service fails, another one takes its place.
pub struct Follower {
    door: Handle,
    /// It has been asked for what comes next.
    connection: Option<Owned>,
    next: u64,
}

impl Follower {
    /// From the start of the log.
    pub fn new(door: Handle) -> Self {
        Self { door, connection: None, next: 0 }
    }

    /// Where a message has to be for [`Self::read`]. `None` if the log cannot be followed, at least now.
    pub fn channel(&mut self) -> Option<Handle> {
        if self.connection.is_none() {
            self.connection = connect(self.door, NOW).ok();
            self.ask();
        }
        self.connection.as_ref().map(Owned::get)
    }

    fn ask(&mut self) {
        let mut letter = Letter::EMPTY;
        Request::Follow(self.next).write(&mut letter);
        self.connection.take_if(|connection| send(connection.get(), &letter).is_err());
    }

    /// Gives to `tell` all that there is now, unless it takes longer than that.
    pub fn catch_up(&mut self, limit: u64, mut tell: impl FnMut(&str)) {
        while let Some(channel) = self.channel()
            && wait_for(ConditionKind::MESSAGE, channel, limit).is_ok()
            && self.read(&mut tell)
        {}
    }

    /// Gives what has come to `tell`. Returns whether there was more when it was sent.
    pub fn read(&mut self, tell: impl FnMut(&str)) -> bool {
        let Some(connection) = &self.connection else { return false };
        let mut letter = Letter::EMPTY;
        let mut has_more = false;
        match receive(connection.get(), &mut letter, NOW) {
            Ok(_) => {
                if let Some((start, text)) = read_piece(&letter) {
                    let told = tell_whole_characters(whole_lines(text), tell);
                    self.next = start.saturating_add(told as u64);
                    has_more = text.len() as u64 == LOG_PIECE;
                }
                self.ask();
            }
            // It is something of this moment.
            Err(Error::TIMED_OUT | Error::INTERRUPTED | Error::OUT_OF_MEMORY) => (),
            Err(_) => self.connection = None,
        }
        has_more
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_that_is_cut_waits_for_the_rest() {
        assert_eq!(whole_lines(b"one\ntwo\nthr"), b"one\ntwo\n");
        assert_eq!(whole_lines(b"one\n"), b"one\n");
        // It does not fit in a piece, or it is the start of one that somebody writes little by little.
        assert_eq!(whole_lines(b"one"), b"one");
        assert_eq!(whole_lines(b""), b"");
    }

    #[test]
    fn a_character_that_is_cut_waits_for_the_rest() {
        let told = |text: &[u8]| {
            let mut all = String::new();
            let count = tell_whole_characters(text, |text| all.push_str(text));
            (all, count)
        };
        assert_eq!(told(b""), (String::new(), 0));
        assert_eq!(told("año\n".as_bytes()), ("año\n".into(), 5));
        assert_eq!(told(b"a\xc3"), ("a".into(), 1));
        assert_eq!(told(b"a\xe2\x82"), ("a".into(), 1));
        // The start of the first one is lost.
        assert_eq!(told(b"\xb1o"), ("?o".into(), 2));
        assert_eq!(told(b"a\xffo\xc3"), ("a?o".into(), 3));
        // It is cut, but not at the end: the rest will never come.
        assert_eq!(told(b"a\xe2\x82o"), ("a?o".into(), 4));
        // There will not be anything else.
        assert_eq!(told(b"\xe2\x82"), ("?".into(), 2));
    }

    #[test]
    fn a_piece_is_understood_at_the_other_side() {
        let mut letter = Letter::EMPTY;
        for text in [&[][..], b"a", &[b'a'; LOG_PIECE as usize]] {
            write_piece(&mut letter, 1 << 40, text);
            assert_eq!(read_piece(&letter), Some((1 << 40, text)));
        }
        letter.len = 7;
        assert_eq!(read_piece(&letter), None);
    }
}
