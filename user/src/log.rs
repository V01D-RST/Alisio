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

//! The log: how a program writes in it, and what the service that takes care of it understands.
//!
//! Each line is a message, and the service answers when it is written. That way, what a program said before
//! failing is not lost, and the lines are in order. An answer with something in it is a refusal.
//!
//! The console, and who saves it in a disk, can also ask for what there is after some position, and they get it
//! when there is something: see [`follow`].

use core::fmt;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use alisio_abi::program::*;

use crate::call;
use crate::doors::connect;
use crate::messages::ask;
use crate::names::Name;
use crate::objects::close;
use crate::text::Text;
use crate::waits::after;

pub mod follow;
pub mod saver;

/// The longest line, in bytes: with who writes it, which can be two names and what goes between them, all of it
/// fits in one of the kernel.
pub const LONGEST: usize = LOG_LIMIT as usize - (2 * Name::SIZE + 1) - SEPARATOR.len();
const SEPARATOR: &str = ": ";
/// The answer to what is not a line.
pub const REFUSED: &[u8] = &[1];

/// Where the lines of this program go.
#[derive(Clone, Copy, Debug)]
pub enum Destination {
    /// It cannot write, unless this is a test: there, the kernel lets it.
    Nobody,
    /// To the kernel, with the name of this program.
    Machine(Handle, &'static Name),
    /// To the service at the other side of that door.
    Service(Handle),
}

/// Handles, or 0.
static MACHINE: AtomicU32 = AtomicU32::new(0);
static DOOR: AtomicU32 = AtomicU32::new(0);
static CONNECTION: AtomicU32 = AtomicU32::new(0);
static NAME: AtomicPtr<Name> = AtomicPtr::new(null_mut());
static HAS_WRITTEN: AtomicBool = AtomicBool::new(false);

/// Only the first thing in a program: nobody can be writing.
pub fn write_to(destination: Destination) {
    let (machine, door, name) = match destination {
        Destination::Nobody => (0, 0, null_mut()),
        Destination::Machine(machine, name) => (machine.0, 0, (&raw const *name).cast_mut()),
        Destination::Service(door) => (0, door.0, null_mut()),
    };
    NAME.store(name, Ordering::Relaxed);
    [(&MACHINE, machine), (&DOOR, door), (&CONNECTION, 0)]
        .into_iter()
        .for_each(|(place, handle)| place.store(handle, Ordering::Release));
}

/// Like `println!`. What does not fit in a line is lost, and so is everything if nobody writes it soon.
#[macro_export]
macro_rules! log {
    ($($arguments:tt)*) => {
        $crate::log::write_line(::core::format_args!($($arguments)*))
    };
}

pub fn write_line(arguments: fmt::Arguments) {
    let line = Text::<LONGEST>::of(arguments);
    if cfg!(test) {
        // There is no kernel of ours there.
        #[cfg(test)]
        std::println!("{}", line.as_str());
        return;
    }
    // If it cannot be written, there is nobody else to tell.
    _ = match DOOR.load(Ordering::Acquire) {
        0 => write_in_kernel(line.as_str()),
        door => tell(Handle(door), line.as_str()),
    };
}

/// Whether this program has written in the log of the kernel without the service since the last time that this
/// was asked.
pub fn has_written() -> bool {
    HAS_WRITTEN.swap(false, Ordering::AcqRel)
}

fn write_in_kernel(text: &str) -> Result<(), Error> {
    let machine = Handle(MACHINE.load(Ordering::Acquire));
    // SAFETY: it is null, or it comes from a reference that is valid for ever.
    let result = match unsafe { NAME.load(Ordering::Relaxed).as_ref() } {
        Some(name) => write(machine, name, text),
        None => write_as_it_is(machine, text),
    };
    HAS_WRITTEN.store(true, Ordering::Release);
    result
}

/// Writes a line of somebody. `machine` is what is needed for that.
pub fn write(machine: Handle, who: &impl fmt::Display, text: &str) -> Result<(), Error> {
    let line = Text::<{ LOG_LIMIT as usize }>::of(format_args!("{who}{SEPARATOR}{text}"));
    write_as_it_is(machine, line.as_str())
}

/// Copies what the kernel has written since some position, as much as fits. Gives where that starts, which is
/// later if a part is lost, and how long it is.
pub fn read_from(machine: Handle, position: u64, place: &mut [u8]) -> Result<(u64, usize), Error> {
    let size = place.len().min(LOG_PIECE as usize) as u64;
    // SAFETY: the kernel only writes there.
    let value = unsafe { call(READ_LOG, [machine.0.into(), position, place.as_mut_ptr() as u64, size]) }?;
    Ok((value & ((1 << 48) - 1), (value >> 48) as usize))
}

fn write_as_it_is(machine: Handle, text: &str) -> Result<(), Error> {
    // SAFETY: the kernel only reads the text.
    unsafe { call(LOG, [machine.0.into(), text.as_ptr() as u64, text.len() as u64]) }.map(drop)
}

/// Lets the service write it.
fn tell(door: Handle, text: &str) -> Result<(), Error> {
    /// If the service is not there for longer, this program does not wait for it.
    const LONGEST_WAIT: u64 = 1_000_000_000;
    let limit = after(LONGEST_WAIT);
    let mut letter = Letter::EMPTY;
    let mut result = Ok(());
    // If the service has failed, another one takes its place. A line that is there twice is better than
    // one that is not there.
    for _ in 0..2 {
        let connection = connection(door, limit)?;
        Request::Line(text).write(&mut letter);
        result = ask(connection, &mut letter, limit);
        if !matches!(result, Err(Error::CLOSED | Error::BAD_HANDLE)) {
            break;
        }
        // Another thread may have done it before.
        if CONNECTION.compare_exchange(connection.0, 0, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            close(connection)?;
        }
    }
    result
}

/// That of this program. All its threads share it.
fn connection(door: Handle, limit: u64) -> Result<Handle, Error> {
    let current = CONNECTION.load(Ordering::Acquire);
    if current != 0 {
        return Ok(Handle(current));
    }
    let new = connect(door, limit)?;
    match CONNECTION.compare_exchange(0, new.get().0, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Ok(new.release()),
        // Another thread was faster.
        Err(current) => Ok(Handle(current)),
    }
}

/// What the service can be asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request<'a> {
    /// Write that, of [`LONGEST`] at most.
    Line(&'a str),
    /// Send what there is from that position on, when there is something.
    Follow(u64),
}

impl<'a> Request<'a> {
    const LINE: u8 = 1;
    const FOLLOW: u8 = 2;

    pub fn write(self, letter: &mut Letter) {
        let position;
        let (kind, rest) = match self {
            Self::Line(text) => (Self::LINE, text.as_bytes()),
            Self::Follow(from) => {
                position = from.to_le_bytes();
                (Self::FOLLOW, &position[..])
            }
        };
        letter.write(&[kind], &[]);
        letter.bytes[1..=rest.len()].copy_from_slice(rest);
        letter.len += rest.len() as u32;
    }

    pub fn read(letter: &'a Letter) -> Option<Self> {
        let (kind, rest) = letter.bytes().split_first().filter(|_| letter.handles().is_empty())?;
        match *kind {
            Self::LINE if rest.len() <= LONGEST => str::from_utf8(rest).ok().map(Self::Line),
            Self::FOLLOW => Some(Self::Follow(u64::from_le_bytes(rest.try_into().ok()?))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Client;
    use core::fmt::Write;

    #[test]
    fn the_longest_line_fits_with_the_longest_name() {
        let mut line = Text::<{ LOG_LIMIT as usize }>::EMPTY;
        let (name, text) = (Name::new("exactly-16-chars"), "a".repeat(LONGEST));
        let who = Client { name, introduced_by: Some(name) };
        assert!(write!(line, "{who}{SEPARATOR}{text}").is_ok());
    }

    #[test]
    fn the_service_only_accepts_lines() {
        let with = |bytes: &[u8], handles: &[Handle]| {
            let mut letter = Letter::EMPTY;
            letter.write(&[&[Request::LINE], bytes].concat(), handles);
            match Request::read(&letter)? {
                Request::Line(text) => Some(text.to_owned()),
                Request::Follow(_) => panic!("it is a line"),
            }
        };
        assert_eq!(with("ñandú".as_bytes(), &[]).as_deref(), Some("ñandú"));
        assert_eq!(with(b"", &[]).as_deref(), Some(""));
        assert_eq!(with(&[b'a'; LONGEST], &[]).map(|text| text.len()), Some(LONGEST));
        assert_eq!(with(&[b'a'; LONGEST + 1], &[]), None, "too long");
        assert_eq!(with(&[b'a', 0xff], &[]), None, "it is not text");
        assert_eq!(with(b"a", &[Handle(1)]), None, "nobody wants that object");
    }

    #[test]
    fn a_request_is_understood_at_the_other_side() {
        let longest = "a".repeat(LONGEST);
        for request in [Request::Line(""), Request::Line(&longest), Request::Follow(0), Request::Follow(!7)] {
            let mut letter = Letter::EMPTY;
            request.write(&mut letter);
            assert_eq!(Request::read(&letter), Some(request));
        }
        let with = |bytes: &[u8]| {
            let mut letter = Letter::EMPTY;
            letter.write(bytes, &[]);
            Request::read(&letter).is_some()
        };
        assert!(with(&[2, 0, 0, 0, 0, 0, 0, 0, 0]));
        for wrong in [&[][..], &[0], &[3], &[2], &[2; 8], &[2; 10]] {
            assert!(!with(wrong), "{wrong:?}");
        }
    }
}
