//! What some programs can ask `init` for: what is running, to end it, and to restart the computer
//! (docs/adr/0017). Others tell it which devices they find (docs/adr/0018).
//!
//! Each one has a channel only for that. It is not a door, because there never will be another `init` behind it.

use alisio_abi::program::*;

use crate::devices::{Connection, Identity};
use crate::doors::Failure;
use crate::messages::{ask, send};
use crate::names::Name;
use crate::objects::Owned;
use crate::programs::Limits;
use crate::waits::after;

/// The name of that channel.
pub const INIT: Name = Name::new("init");

/// One of these at a time, and its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// How is the program with that number, from 0 to the last one? See [`Program`].
    Program(u64),
    /// End that one, with all that it has started. If others need it, it starts again.
    End(Name),
    /// What is the device with that number, from 0 to the last one? See [`Device`].
    Device(u64),
    /// See [`Memory`].
    Memory,
    /// End all in order, and restart.
    Restart,
    /// There is another device, and this is the door for its driver. It is closed when the device is not there
    /// any more. If `init` does not want it, it closes the other side. Nobody waits for an answer.
    Found(Identity, Handle),
}

/// One of those that `init` looks after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    pub name: Name,
    pub state: State,
    /// How many times it has started.
    pub starts: u64,
    /// What it has now, with all that it has started: in bytes, and in threads.
    pub memory: u64,
    pub threads: u64,
    pub limits: Limits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    /// It has been told to end, or has ended and something of it is still there.
    Ending,
    /// It will start again soon.
    Waiting,
    /// It will not start again, or it never started.
    Over,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub identity: Identity,
    /// The program that drives it.
    pub driver: Option<Name>,
}

/// In bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub all: u64,
    pub free: u64,
    /// What the programs have, and what the kernel needs for them.
    pub programs: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Program(Program),
    Device(Device),
    Memory(Memory),
    Done,
    /// There is no such thing, or it cannot be done now.
    Refused,
}

/// Messages have a number that says what they are, and then up to these, or a name.
const MOST_NUMBERS: usize = 6;

/// Writes the number that says what it is, a name that can be empty, and what it needs.
fn write(letter: &mut Letter, kind: u8, name: Option<Name>, numbers: &[u64]) {
    letter.write(&[kind], &[]);
    let mut add = |bytes: &[u8]| {
        let len = letter.len as usize;
        letter.bytes[len..len + bytes.len()].copy_from_slice(bytes);
        letter.len += bytes.len() as u32;
    };
    match &name {
        Some(name) => add(name.bytes()),
        None => add(&[0; Name::SIZE]),
    }
    numbers.iter().for_each(|number| add(&number.to_le_bytes()));
}

/// What [`write`] has written, with a 0 in the place of each number that is not there.
fn read(letter: &Letter) -> Option<(u8, Option<Name>, [u64; MOST_NUMBERS])> {
    let (kind, rest) = letter.bytes().split_first()?;
    let (name, rest) = rest.split_first_chunk::<{ Name::SIZE }>()?;
    let name = if *name == [0; Name::SIZE] { None } else { Some(Name::read(name)?) };
    let (all, []) = rest.as_chunks() else { return None };
    let mut numbers = [0; MOST_NUMBERS];
    if all.len() > numbers.len() {
        return None;
    }
    numbers.iter_mut().zip(all).for_each(|(place, number)| *place = u64::from_le_bytes(*number));
    Some((*kind, name, numbers))
}

fn numbers_of(identity: Identity) -> [u64; 4] {
    let Identity { connection, vendor, model, class } = identity;
    [connection as u64, vendor.into(), model.into(), class.into()]
}

fn read_identity(&[connection, vendor, model, class]: &[u64; 4]) -> Option<Identity> {
    let connection = *[Connection::Pci, Connection::Usb].get(usize::try_from(connection).ok()?)?;
    Some(Identity {
        connection,
        vendor: vendor.try_into().ok()?,
        model: model.try_into().ok()?,
        class: class.try_into().ok()?,
    })
}

impl Request {
    fn write(self, letter: &mut Letter) {
        match self {
            Self::Program(number) => write(letter, 1, None, &[number]),
            Self::End(name) => write(letter, 2, Some(name), &[]),
            Self::Device(number) => write(letter, 3, None, &[number]),
            Self::Memory => write(letter, 4, None, &[]),
            Self::Restart => write(letter, 5, None, &[]),
            Self::Found(identity, door) => {
                write(letter, 6, None, &numbers_of(identity));
                (letter.handles[0], letter.count) = (door, 1);
            }
        }
    }

    pub fn read(letter: &Letter) -> Option<Self> {
        Some(match (read(letter)?, letter.handles()) {
            ((1, None, [number, ..]), []) => Self::Program(number),
            ((2, Some(name), _), []) => Self::End(name),
            ((3, None, [number, ..]), []) => Self::Device(number),
            ((4, None, _), []) => Self::Memory,
            ((5, None, _), []) => Self::Restart,
            ((6, None, [a, b, c, d, ..]), [door]) => Self::Found(read_identity(&[a, b, c, d])?, *door),
            _ => return None,
        })
    }
}

impl Answer {
    pub fn write(self, letter: &mut Letter) {
        match self {
            Self::Done => write(letter, 0, None, &[]),
            Self::Program(Program { name, state, starts, memory, threads, limits }) => {
                let numbers = [state as u64, starts, memory, threads, limits.memory, limits.threads];
                write(letter, 1, Some(name), &numbers);
            }
            Self::Device(Device { identity, driver }) => write(letter, 2, driver, &numbers_of(identity)),
            Self::Memory(Memory { all, free, programs }) => write(letter, 3, None, &[all, free, programs]),
            Self::Refused => write(letter, 4, None, &[]),
        }
    }

    fn read(letter: &Letter) -> Option<Self> {
        Some(match read(letter)? {
            (0, ..) => Self::Done,
            (1, Some(name), [state, starts, memory, threads, limit, most_threads]) => {
                let states = [State::Running, State::Ending, State::Waiting, State::Over];
                let state = *states.get(state as usize)?;
                let limits = Limits { memory: limit, threads: most_threads };
                Self::Program(Program { name, state, starts, memory, threads, limits })
            }
            (2, driver, [a, b, c, d, ..]) => {
                Self::Device(Device { identity: read_identity(&[a, b, c, d])?, driver })
            }
            (3, _, [all, free, programs, ..]) => Self::Memory(Memory { all, free, programs }),
            (4, ..) => Self::Refused,
            _ => return None,
        })
    }
}

/// `init`, for a program that can ask it.
#[derive(Clone, Copy, Debug)]
pub struct Init(Handle);

impl Init {
    /// `channel` is what the program has got with the name [`INIT`].
    pub fn new(channel: Handle) -> Self {
        Self(channel)
    }

    pub fn ask(&self, request: Request) -> Result<Answer, Failure> {
        /// It never waits for others.
        const LONGEST_WAIT: u64 = 10_000_000_000;
        let mut letter = Letter::EMPTY;
        request.write(&mut letter);
        ask(self.0, &mut letter, after(LONGEST_WAIT)).map_err(Failure::Kernel)?;
        Answer::read(&letter).filter(|_| letter.handles().is_empty()).ok_or(Failure::Refused)
    }

    /// See [`Request::Found`].
    pub fn tell_of(&self, identity: Identity, door: Owned) -> Result<(), Error> {
        let mut letter = Letter::EMPTY;
        Request::Found(identity, door.get()).write(&mut letter);
        send(self.0, &letter)?;
        door.release();
        Ok(())
    }

    /// All those that it looks after, in the order of its table.
    pub fn programs(&self) -> impl Iterator<Item = Program> {
        (0..).map_while(|number| match self.ask(Request::Program(number)) {
            Ok(Answer::Program(program)) => Some(program),
            _ => None,
        })
    }

    pub fn devices(&self) -> impl Iterator<Item = Device> {
        (0..).map_while(|number| match self.ask(Request::Device(number)) {
            Ok(Answer::Device(device)) => Some(device),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: Name = Name::new("keyboard");

    fn letter(write: impl FnOnce(&mut Letter)) -> Letter {
        let mut letter = Letter::EMPTY;
        write(&mut letter);
        letter
    }

    #[test]
    fn a_request_is_understood_at_the_other_side() {
        let identity =
            Identity { connection: Connection::Usb, vendor: 0xffff, model: 0x1234, class: 3 << 16 };
        let all = [Request::Program(7), Request::End(NAME), Request::Device(!0), Request::Memory];
        for request in all.into_iter().chain([Request::Restart, Request::Found(identity, Handle(7))]) {
            assert_eq!(Request::read(&letter(|letter| request.write(letter))), Some(request));
        }
    }

    #[test]
    fn an_answer_is_understood_at_the_other_side() {
        let limits = Limits { memory: 4 << 20, threads: 5 };
        let program = |state| {
            Answer::Program(Program { name: NAME, state, starts: 2, memory: 1 << 40, threads: 3, limits })
        };
        let device = |connection, driver| {
            let identity = Identity { connection, vendor: 0xffff, model: 0x1234, class: 0x0c_0330 };
            Answer::Device(Device { identity, driver })
        };
        for answer in [
            Answer::Done,
            Answer::Refused,
            program(State::Running),
            program(State::Ending),
            program(State::Waiting),
            program(State::Over),
            device(Connection::Pci, None),
            device(Connection::Usb, Some(NAME)),
            Answer::Memory(Memory { all: 9, free: 5, programs: 1 }),
        ] {
            assert_eq!(Answer::read(&letter(|letter| answer.write(letter))), Some(answer));
        }
    }

    #[test]
    fn what_nobody_should_send_is_refused() {
        let with = |change: fn(&mut Letter)| {
            let mut letter = letter(|letter| Request::End(NAME).write(letter));
            change(&mut letter);
            Request::read(&letter).is_some()
        };
        assert!(with(|_| ()));
        assert!(!with(|letter| letter.count = 1), "nobody wants that object");
        assert!(!with(|letter| letter.len = 0));
        assert!(!with(|letter| letter.len -= 1));
        assert!(!with(|letter| letter.len += 1));
        assert!(!with(|letter| letter.len = Letter::MAX_LEN as u32));
        assert!(!with(|letter| letter.bytes[0] = 0) && !with(|letter| letter.bytes[0] = 7));
        assert!(!with(|letter| letter.bytes[0] = 5), "that has no name");
        assert!(!with(|letter| letter.bytes[1] = b' '));
        assert!(!with(|letter| letter.bytes[1..].fill(0)), "whom?");
        let found = |numbers: &[u64], handles: &[Handle]| {
            let mut letter = letter(|letter| write(letter, 6, None, numbers));
            letter.handles[..handles.len()].copy_from_slice(handles);
            letter.count = handles.len() as u32;
            Request::read(&letter).is_some()
        };
        assert!(found(&[1, 2, 3, 4], &[Handle(5)]));
        assert!(!found(&[1, 2, 3, 4], &[]) && !found(&[1, 2, 3, 4], &[Handle(5), Handle(7)]));
        assert!(!found(&[2, 2, 3, 4], &[Handle(5)]) && !found(&[1, 1 << 16, 3, 4], &[Handle(5)]));
        let strange = letter(|letter| write(letter, 1, Some(NAME), &[4]));
        assert_eq!(Answer::read(&strange), None, "there is no such state");
        let long = letter(|letter| write(letter, 1, None, &[4; MOST_NUMBERS + 1]));
        assert_eq!(Request::read(&long), None, "nothing has that many numbers");
    }
}
