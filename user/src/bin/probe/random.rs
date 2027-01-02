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

//! Calls without any sense. The program remembers what each of its handles is, so it knows which
//! mistake the kernel must find.

use core::sync::atomic::{AtomicU32, Ordering};

use alisio_abi::program::*;
use system::birth::{First, Own};
use system::objects::{close, create_memory, create_process, create_space, map, unmap};
use system::waits::{after, not_same, on};
use system::{call, log};

use crate::objects::{RW, RX, start_second};

pub struct Random(pub u64);

impl Random {
    /// SplitMix64, in the public domain.
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    /// Any of them, or almost any number.
    fn one_of<const N: usize>(&mut self, usual: [u64; N]) -> u64 {
        match self.below(8) {
            0 => self.next() >> self.below(64),
            1 => (1 << self.below(64)) - self.below(2),
            _ => usual[self.below(N as u64) as usize],
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Memory,
    Space,
    Process,
    Thread,
    Event,
    Channel,
    Reply,
    Group,
}

#[derive(Clone, Copy)]
struct Known {
    handle: u64,
    kind: Kind,
    rights: Rights,
    /// The same for both sides of a channel.
    channel: u32,
}

const CALLS: u32 = 25_000;
const MOST: usize = 128;
/// The most that a call can give.
const MOST_AT_ONCE: usize = Letter::MAX_HANDLES + 1;
const CLOSED: usize = 16;

struct State {
    random: Random,
    open: [Known; MOST],
    count: usize,
    closed: [u64; CLOSED],
    channels: u32,
    letter: Letter,
}

impl State {
    /// A number for a handle, which can be right, closed, nearly right or anything. Half of the
    /// times, if it is right, it is also of that kind.
    fn handle(&mut self, kind: Kind) -> u64 {
        let any = self.random.below(self.count.max(1) as u64) as usize;
        let mut following = self.open[any..self.count].iter();
        let open = match following.find(|known| known.kind == kind) {
            Some(known) if self.random.below(2) == 0 => known.handle,
            _ => self.open[any].handle,
        };
        match self.random.below(16) {
            0 => self.closed[self.random.below(CLOSED as u64) as usize],
            1 => open ^ 1 << self.random.below(64),
            2 => self.random.next() >> self.random.below(64),
            _ => open,
        }
    }

    /// What the kernel must find in a handle for something that needs all that.
    fn check(&self, handle: u64, kinds: &[Kind], needed: Rights) -> Result<(), Error> {
        let known = self.open[..self.count].iter().find(|known| known.handle == handle);
        let known = known.ok_or(Error::BAD_HANDLE)?;
        if !kinds.contains(&known.kind) {
            return Err(Error::WRONG_OBJECT);
        }
        if known.rights.include(needed) { Ok(()) } else { Err(Error::NO_PERMISSION) }
    }

    fn find(&self, handle: u64) -> &Known {
        self.open[..self.count].iter().find(|known| known.handle == handle).expect("it was right")
    }

    fn add(&mut self, handle: u64, kind: Kind, rights: Rights) {
        self.add_known(Known { handle, kind, rights, channel: 0 });
    }

    fn add_known(&mut self, known: Known) {
        let handle = known.handle;
        assert!(handle != 0 && self.open[..self.count].iter().all(|known| known.handle != handle));
        for closed in &mut self.closed {
            if *closed == handle {
                *closed = 0;
            }
        }
        self.open[self.count] = known;
        self.count += 1;
    }

    fn remove(&mut self, handle: u64) {
        let position = self.open[..self.count].iter().position(|known| known.handle == handle);
        let position = position.expect("it was open");
        self.count -= 1;
        self.open[position] = self.open[self.count];
        self.closed[self.random.below(CLOSED as u64) as usize] = handle;
    }
}

const PAGE: u64 = 4096;
const HERE: u64 = 0x5000_0000;
const MOST_MEMORY: u64 = 4 << 20;
/// Nothing large can be there. Below the upper part there can be anything, once it is of another
/// program.
const NOWHERE: [u64; 4] = [0, UPPER_PART.start, 1 << 47, STACK_END - 8];

pub fn call_anything(seed: u64, first: First) {
    // What this program is made of is out of its own reach.
    let First { own: Own { process, space, .. }, machine, .. } = first;
    system::log::write_to(system::log::Destination::Nobody);
    [process, space, machine].into_iter().for_each(|handle| close(handle).expect("it is its own"));
    let nothing = Known { handle: 0, kind: Kind::Memory, rights: Rights::NONE, channel: 0 };
    let mut state = State {
        random: Random(seed),
        open: [nothing; MOST],
        count: 0,
        closed: [process.0.into(), space.0.into(), machine.0.into(), 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        channels: 0,
        letter: Letter::EMPTY,
    };
    let mut successes = [0u32; LAST_CALL as usize + 1];
    for step in 0..CALLS {
        if state.count > MOST - MOST_AT_ONCE {
            for _ in 0..MOST / 2 {
                let handle = state.open[state.random.below(state.count as u64) as usize].handle;
                close(Handle(handle as u32)).expect("it is open");
                state.remove(handle);
            }
        }
        let number = loop {
            match 1 + state.random.below(LAST_CALL) {
                EXIT | LOG | EXIT_THREAD => (),
                // It ends in a report in the log.
                START_THREAD if state.random.below(20) > 0 => (),
                // Very few find the right space, memory, size and place.
                TIME if state.random.below(8) > 0 => break MAP,
                CREATE_SPACE | CREATE_CHANNEL if state.random.below(2) == 0 => break MAP,
                number => break number,
            }
        };
        let done = match number {
            SEND | RECEIVE | CALL | REPLY => state.use_letter(number, step),
            WAIT => state.wait(step),
            WAKE | REQUEUE => state.use_words(number, step),
            ENTER => state.enter(step),
            _ => one_call(&mut state, number, step),
        };
        successes[number as usize] += u32::from(done);
    }
    for number in CLOSE..=LAST_CALL {
        // Threads in other programs are few. Nobody waits for an answer: there are no more threads.
        // It has no device.
        if ![EXIT_THREAD, START_THREAD, INTERRUPT, REPLY].contains(&number) && number < FIND_DEVICE {
            assert!(successes[number as usize] > 5, "call {number}: {successes:?}");
        }
    }
    log!("{CALLS} calls, and {} did something", successes.iter().sum::<u32>());
}

/// Returns whether it did something.
fn one_call(state: &mut State, number: u64, step: u32) -> bool {
    let kind = match number {
        MAP | UNMAP | CREATE_PROCESS | CLONE => Kind::Space,
        SIGNAL | CLEAR => Kind::Event,
        INTERRUPT => Kind::Thread,
        SET_LIMIT | LOOK_AT_GROUP => Kind::Group,
        KILL | STATUS if state.random.below(4) == 0 => Kind::Group,
        _ => Kind::Process,
    };
    let handles = [state.handle(kind), state.handle(Kind::Memory)];
    let address = state.random.one_of([HERE, HERE + PAGE, HERE + 3 * PAGE, ADDRESSES.start, 0]);
    let size = state.random.one_of([PAGE, 2 * PAGE, 5 * PAGE, 600 * PAGE, 0]);
    let offset = state.random.one_of([0, 0, PAGE, 2 * PAGE]);
    let rights = match state.random.below(4) {
        0 => state.random.next() >> state.random.below(64),
        1 => Rights::ALL.0.into(),
        _ => state.random.below(1 << 8),
    };
    let when_cloned = state.random.one_of([0, 0, COPIED, COPIED, OMITTED, ZEROED, ZEROED + COPIED]);
    let access = state.random.one_of([1, 1, 3, 3, 5, 7]) | when_cloned;
    let [first, second] = handles;
    let are_known = |rights: u64| rights <= Rights::ALL.0.into();
    let as_rights = |rights: u64| Rights(rights as u32);
    // Too much for all, but that they could have: the others would be left without any.
    let memory_size = if (MOST_MEMORY..2 << 30).contains(&size) { size % MOST_MEMORY } else { size };
    let is_size = memory_size != 0 && memory_size.is_multiple_of(PAGE);
    // Whoever pays for something new.
    let group = if state.random.below(2) == 0 { 0 } else { state.handle(Kind::Group) };
    let has_group = |state: &State| match group {
        0 => Ok(()),
        group => state.check(group, &[Kind::Group], Rights::CONTROL),
    };
    let resource = state.random.one_of([MEMORY, MEMORY, THREADS]);
    // For something that comes before the last handle.
    let mut other_errors: &[Error] = &[];
    // What the handles deserve, if the arguments are not wrong by themselves.
    let (arguments, expected) = match number {
        CLOSE => ([first, 0, 0, 0, 0, 0], state.check(first, &ALL_KINDS, Rights::NONE)),
        COPY if !are_known(rights) => ([first, rights, 0, 0, 0, 0], Err(Error::BAD_ARGUMENT)),
        COPY => {
            let needed = as_rights(rights).and(Rights::COPY);
            ([first, rights, 0, 0, 0, 0], state.check(first, &ALL_KINDS, needed))
        }
        CREATE_MEMORY => {
            let expected = if is_size { has_group(state) } else { Err(Error::BAD_ARGUMENT) };
            ([memory_size, group, 0, 0, 0, 0], expected)
        }
        CREATE_SPACE | CREATE_GROUP => ([group, 0, 0, 0, 0, 0], has_group(state)),
        SET_LIMIT | LOOK_AT_GROUP if resource > THREADS => {
            ([first, resource, 0, 0, 0, 0], Err(Error::BAD_ARGUMENT))
        }
        SET_LIMIT => {
            let limit = state.random.one_of([NO_LIMIT, NO_LIMIT, 64 * PAGE, 3]);
            ([first, resource, limit, 0, 0, 0], state.check(first, &[Kind::Group], Rights::CONTROL))
        }
        LOOK_AT_GROUP if offset > LIMIT => ([first, resource, offset, 0, 0, 0], Err(Error::BAD_ARGUMENT)),
        LOOK_AT_GROUP if first == 0 => ([0, resource, offset, 0, 0, 0], Ok(())),
        LOOK_AT_GROUP => {
            ([first, resource, offset, 0, 0, 0], state.check(first, &[Kind::Group], Rights::WAIT))
        }
        MAP => {
            let rights = access & u64::from(Rights::ALL.0);
            let expected = if ![0, COPIED, OMITTED, ZEROED].contains(&(access - rights)) {
                Err(Error::BAD_ARGUMENT)
            } else if address.checked_add(size).is_none() {
                Err(Error::BAD_ADDRESS)
            } else {
                let is_copied = access - rights == COPIED;
                let needed = as_rights(rights).and(Rights::READ);
                let needed = if is_copied { needed.without(Rights::WRITE) } else { needed };
                let space = state.check(first, &[Kind::Space], Rights::CONTROL);
                space.and_then(|()| state.check(second, &[Kind::Memory], needed))
            };
            ([first, address, second, offset, size, access], expected)
        }
        UNMAP if address.checked_add(size).is_none() => {
            ([first, address, size, 0, 0, 0], Err(Error::BAD_ADDRESS))
        }
        UNMAP => ([first, address, size, 0, 0, 0], state.check(first, &[Kind::Space], Rights::CONTROL)),
        CREATE_PROCESS | CLONE => {
            let expected = state.check(first, &[Kind::Space], Rights::CONTROL);
            ([first, group, 0, 0, 0, 0], expected.and_then(|()| has_group(state)))
        }
        START_THREAD if offset > BACKGROUND => {
            ([first, address, size, 0, second, offset], Err(Error::BAD_ARGUMENT))
        }
        START_THREAD => {
            let given = if size == 0 { 0 } else { second };
            let mut expected = state.check(first, &[Kind::Process], Rights::CONTROL);
            if expected.is_ok() && given != 0 {
                expected = state.check(given, &ALL_KINDS, Rights::SEND);
                // The process had ended, or its group has a limit.
                other_errors = &[Error::ENDED, Error::OUT_OF_MEMORY];
            }
            ([first, address, size, 0, given, offset], expected)
        }
        KILL => ([first, 0, 0, 0, 0, 0], state.check(first, &[Kind::Process, Kind::Group], Rights::CONTROL)),
        STATUS => ([first, 0, 0, 0, 0, 0], state.check(first, &KINDS_THAT_END, Rights::WAIT)),
        TIME | CREATE_CHANNEL => ([0; 6], Ok(())),
        CREATE_EVENT => {
            ([offset, 0, 0, 0, 0, 0], if offset <= MANUAL { Ok(()) } else { Err(Error::BAD_ARGUMENT) })
        }
        SIGNAL | CLEAR => ([first, 0, 0, 0, 0, 0], state.check(first, &[Kind::Event], Rights::SIGNAL)),
        INTERRUPT => ([first, 0, 0, 0, 0, 0], state.check(first, &[Kind::Thread], Rights::CONTROL)),
        LEND => {
            let access = access & 7;
            let is_right = access & !u64::from(RW.0) == 0
                && access != 0
                && size != 0
                && (offset | size).is_multiple_of(PAGE);
            // None of them is a device.
            let expected = if is_right { state.check(first, &[], RW) } else { Err(Error::BAD_ARGUMENT) };
            ([first, second, offset, size, access, address], expected)
        }
        FIND_DEVICE | LOOK_AT_DEVICE | DRIVE | GET_REGISTERS | LISTEN | READ_PORT | WRITE_PORT => {
            ([first, offset, 0, 0, 0, 0], state.check(first, &[], Rights::CONTROL))
        }
        READ_LOG => ([first, offset, address, 0, 0, 0], state.check(first, &[], Rights::READ)),
        LOOK_AT_MACHINE => {
            let is_right = offset <= FREE_MEMORY;
            let expected =
                if is_right { state.check(first, &[], Rights::READ) } else { Err(Error::BAD_ARGUMENT) };
            ([first, offset, 0, 0, 0, 0], expected)
        }
        _ => unreachable!("call {number}"),
    };
    // SAFETY: this program does not have its own space nor its own process.
    let answer = unsafe { call(number, arguments) };
    let is_right = match (expected, answer) {
        (Err(expected), Err(error)) => error == expected || other_errors.contains(&error),
        (Err(_), Ok(_)) => false,
        (Ok(()), Ok(_)) => true,
        // The handles were right, but not the rest.
        (Ok(()), Err(error)) => match number {
            // The space can be of a group with a limit.
            MAP | UNMAP => [Error::BAD_ARGUMENT, Error::BAD_ADDRESS, Error::OUT_OF_MEMORY].contains(&error),
            START_THREAD => [Error::ENDED, Error::FULL, Error::OUT_OF_MEMORY].contains(&error),
            CREATE_GROUP if error == Error::FULL => group != 0,
            CREATE_MEMORY | CREATE_SPACE | CREATE_PROCESS | CLONE | CREATE_GROUP if group != 0 => {
                [Error::ENDED, Error::OUT_OF_MEMORY].contains(&error)
            }
            // Too much, or too many programs with memory at the same time.
            CREATE_MEMORY | CLONE => error == Error::OUT_OF_MEMORY,
            _ => false,
        },
    };
    assert!(is_right, "step {step}, call {number} {arguments:x?}: {answer:?}, not {expected:?}");
    let Ok(value) = answer else { return false };
    match number {
        CLOSE => state.remove(first),
        COPY => {
            let known = Known { handle: value, rights: as_rights(rights), ..*state.find(first) };
            state.add_known(known);
        }
        TIME => assert!(value > 0),
        CREATE_EVENT => state.add(value, Kind::Event, first_rights::EVENT),
        CREATE_CHANNEL => {
            state.channels += 1;
            for handle in [value & u64::from(u32::MAX), value >> 32] {
                let (kind, rights) = (Kind::Channel, first_rights::CHANNEL);
                state.add_known(Known { handle, kind, rights, channel: state.channels });
            }
        }
        CREATE_MEMORY => state.add(value, Kind::Memory, first_rights::MEMORY),
        CREATE_SPACE | CLONE => state.add(value, Kind::Space, first_rights::SPACE),
        CREATE_PROCESS => state.add(value, Kind::Process, first_rights::PROCESS),
        CREATE_GROUP => state.add(value, Kind::Group, first_rights::GROUP),
        LOOK_AT_GROUP => assert!(offset == LIMIT || value < 1 << 30, "{value:#x}"),
        START_THREAD => {
            state.add(value, Kind::Thread, first_rights::THREAD);
            if arguments[4] != 0 {
                state.remove(arguments[4]);
            }
        }
        STATUS => assert!(value >> 32 <= 4, "{value:#x}"),
        _ => assert_eq!(value, 0),
    }
    true
}

const ALL_KINDS: [Kind; 8] = [
    Kind::Memory,
    Kind::Space,
    Kind::Process,
    Kind::Thread,
    Kind::Event,
    Kind::Channel,
    Kind::Reply,
    Kind::Group,
];

const KINDS_THAT_END: [Kind; 3] = [Kind::Process, Kind::Thread, Kind::Group];

/// Two words that nobody writes.
static WORDS: Words = Words([const { AtomicU32::new(7) }; 2]);

/// The first one is also a word of 8 bytes, but the second one is not.
#[repr(align(8))]
struct Words([AtomicU32; 2]);

impl Words {
    fn address(&self, index: u64) -> u64 {
        self.0[index as usize].as_ptr() as u64
    }
}

impl State {
    /// Writes a letter where the bytes say what the handles are, so that whoever receives them
    /// knows. Returns what the kernel must find in it.
    fn write_letter(&mut self, channel: u32) -> Result<(), Error> {
        let count = if self.random.below(4) == 0 { 0 } else { self.random.below(17) as usize };
        // With more, it would nearly always have some mistake.
        let count = if self.random.below(8) == 0 { count } else { count.min(2) };
        let mut handles = [Handle(0); Letter::MAX_HANDLES];
        let mut result = Ok(());
        let mut bytes = [[0; 12]; Letter::MAX_HANDLES];
        for i in 0..count {
            let number = self.handle(Kind::Event);
            handles[i] = Handle(number as u32);
            let number = handles[i].0.into();
            let is_there_twice = handles[..i].contains(&handles[i]);
            let own = self.check(number, &ALL_KINDS, Rights::SEND);
            result = result.and(if is_there_twice && own.is_ok() { Err(Error::BAD_HANDLE) } else { own });
            if let Some(known) = self.open[..self.count].iter().find(|known| known.handle == number) {
                bytes[i][..4].copy_from_slice(&(known.kind as u32).to_le_bytes());
                bytes[i][4..8].copy_from_slice(&known.rights.0.to_le_bytes());
                bytes[i][8..].copy_from_slice(&known.channel.to_le_bytes());
            }
        }
        self.letter.write(&bytes.as_flattened()[..count * 12], &handles[..count]);
        if result.is_ok()
            && handles[..count].iter().any(|handle| {
                let known = self.find(handle.0.into());
                known.kind == Kind::Channel && known.channel == channel
            })
        {
            result = Err(Error::BAD_ARGUMENT);
        }
        let wrong = 1 << self.random.below(32);
        match self.random.below(16) {
            0 if wrong > Letter::MAX_LEN as u32 => self.letter.len = wrong,
            1 if wrong > Letter::MAX_HANDLES as u32 => self.letter.count = wrong,
            _ => return result,
        }
        Err(Error::BAD_ARGUMENT)
    }

    fn use_letter(&mut self, number: u64, step: u32) -> bool {
        let (kind, needed) = match number {
            REPLY => (Kind::Reply, Rights::WRITE),
            RECEIVE => (Kind::Channel, Rights::READ),
            _ => (Kind::Channel, Rights::WRITE),
        };
        let first = self.handle(kind);
        let mut expected = self.check(first, &[kind], needed);
        let channel = if expected.is_ok() { self.find(first).channel } else { 0 };
        let in_letter = if number == RECEIVE { Ok(()) } else { self.write_letter(channel) };
        // The program can only read its code.
        let address = match self.random.below(20) {
            0 => NOWHERE[self.random.below(4) as usize],
            _ => &raw const self.letter as u64,
        };
        let is_wrong = address != &raw const self.letter as u64;
        expected = expected.and(if is_wrong { Err(Error::BAD_ADDRESS) } else { in_letter });
        let sent = self.letter.handles;
        let sent = &sent[..self.letter.count.min(Letter::MAX_HANDLES as u32) as usize];
        // One of those channels could end up inside itself.
        let is_channel = |handle: &Handle| self.find(handle.0.into()).kind == Kind::Channel;
        let can_be_nested = number != RECEIVE && in_letter.is_ok() && sent.iter().any(is_channel);
        let nested = if can_be_nested { Error::BAD_ARGUMENT } else { Error::NONE };
        // Nobody can answer, because there is no other thread.
        let limit = if self.random.below(2) == 0 { NOW } else { after(1000) };
        // SAFETY: the kernel only writes in the letter, or where there is nothing.
        let answer = unsafe { call(number, [first, address, limit]) };
        let is_right = match (expected, answer) {
            // The letter could be too long for where it is, but not be a letter at all.
            (Err(Error::BAD_ADDRESS), Err(error)) if is_wrong => error == Error::BAD_ADDRESS,
            (Err(expected), Err(error)) => error == expected,
            (Err(_), Ok(_)) => false,
            (Ok(()), Ok(_)) => matches!(number, SEND | RECEIVE),
            (Ok(()), Err(error)) => match number {
                SEND => [Error::FULL, Error::CLOSED].contains(&error) || error == nested,
                RECEIVE => [Error::TIMED_OUT, Error::CLOSED].contains(&error),
                CALL => [Error::FULL, Error::CLOSED, Error::TIMED_OUT].contains(&error) || error == nested,
                _ => error == Error::CLOSED,
            },
        };
        assert!(is_right, "step {step}, call {number} {first:#x} {address:#x}: {answer:?}, not {expected:?}");
        if number != RECEIVE {
            // The question was sent, but the answer did not come.
            let is_empty = (self.letter.len, self.letter.count) == (0, 0);
            let was_sent = answer.is_ok() || answer == Err(Error::TIMED_OUT) && is_empty;
            if was_sent {
                sent.iter().for_each(|handle| self.remove(handle.0.into()));
            }
            return was_sent;
        }
        let Ok(reply) = answer else { return false };
        if reply != 0 {
            self.add(reply, Kind::Reply, first_rights::REPLY);
        }
        for index in 0..self.letter.count as usize {
            let number =
                |at| u32::from_le_bytes(self.letter.bytes[index * 12 + at..][..4].try_into().unwrap());
            let (kind, rights, channel) = (ALL_KINDS[number(0) as usize], Rights(number(4)), number(8));
            let handle = self.letter.handles[index].0.into();
            self.add_known(Known { handle, kind, rights, channel });
        }
        true
    }

    fn wait(&mut self, step: u32) -> bool {
        let count = self.random.below(4) as usize;
        let mode = self.random.one_of([ANY, ANY, ALL]);
        let mut list = [Condition::default(); 4];
        let mut expected =
            if mode > ALL || mode == ALL && count == 0 { Err(Error::BAD_ARGUMENT) } else { Ok(()) };
        for condition in &mut list[..count] {
            let kind = self.random.one_of([1, 2, 3, 4, 5, 8]) as u32;
            let is_word = (6..=9).contains(&kind);
            let (kinds, usual): (&[Kind], _) = match kind {
                1 => (&[Kind::Event], Kind::Event),
                2 => (&KINDS_THAT_END, Kind::Process),
                5 => (&[Kind::Channel, Kind::Reply], Kind::Reply),
                _ => (&[Kind::Channel], Kind::Channel),
            };
            let handle = if is_word && self.random.below(8) > 0 { 0 } else { self.handle(usual) as u32 };
            *condition =
                Condition { kind: ConditionKind(kind), handle: Handle(handle), address: 0, value: 0 };
            if is_word {
                condition.address = WORDS.address(self.random.below(2));
                condition.value = self.random.one_of([7, 7, 0]);
            } else if self.random.below(32) == 0 {
                condition.value = 1;
            }
            let is_aligned = kind != 9 || condition.address == WORDS.address(0);
            let result = if is_word {
                let result = match handle {
                    0 if mode == ALL => Err(Error::BAD_ARGUMENT),
                    0 => Ok(()),
                    _ if count > 1 => Err(Error::BAD_ARGUMENT),
                    handle => match self.check(handle.into(), &[Kind::Thread], Rights::WAIT) {
                        Ok(()) if mode == ALL => Err(Error::BAD_ARGUMENT),
                        result => result,
                    },
                };
                match result {
                    _ if handle != 0 && count > 1 => result,
                    Ok(()) | Err(Error::BAD_ARGUMENT) if !is_aligned => Err(Error::BAD_ADDRESS),
                    result => result,
                }
            } else if kind == 0 || kind > 9 || condition.value != 0 {
                Err(Error::BAD_ARGUMENT)
            } else {
                self.check(handle.into(), kinds, Rights::WAIT)
            };
            expected = expected.and(result);
        }
        let limit = if self.random.below(2) == 0 { NOW } else { after(1000) };
        // SAFETY: the kernel only reads the list.
        let answer = unsafe { call(WAIT, [mode, list.as_ptr() as u64, count as u64, limit]) };
        let is_right = match (expected, answer) {
            (Err(expected), Err(error)) => error == expected,
            (Err(_), Ok(_)) => false,
            (Ok(()), Ok(index)) => index < count as u64 && (mode == ANY || index == 0),
            (Ok(()), Err(error)) => error == Error::TIMED_OUT,
        };
        let list = &list[..count];
        assert!(is_right, "step {step}, wait {mode} {list:x?}: {answer:?}, not {expected:?}");
        answer.is_ok()
    }

    /// Runs whatever there is, for one instruction, or until it finds nothing.
    fn enter(&mut self, step: u32) -> bool {
        let space = self.handle(Kind::Space);
        let mut guest = Guest::default();
        guest.registers.rip = self.random.one_of([HERE, HERE + PAGE, ADDRESSES.start, 1 << 47]);
        guest.registers.rsp = self.random.next();
        guest.registers.rax = self.random.one_of([HERE, HERE + PAGE]);
        guest.registers.rflags = self.random.one_of([1 << 8, 1 << 8, 0]);
        [guest.fs_base, guest.gs_base] = [(); 2].map(|()| self.random.one_of([0, HERE, STACK_END]));
        let own = &raw mut guest as u64;
        let address = if self.random.below(20) == 0 { NOWHERE[self.random.below(4) as usize] } else { own };
        // Those of the program and those of the kernel.
        let exists = |base: u64| [0, (1 << 17) - 1].contains(&(base >> 47));
        let expected = if address < UPPER_PART.start {
            Err(Error::BAD_ADDRESS)
        } else {
            let result = self.check(space, &[Kind::Space], Rights::CONTROL);
            result.and(if address != own {
                Err(Error::BAD_ADDRESS)
            } else if !exists(guest.fs_base) || !exists(guest.gs_base) {
                Err(Error::BAD_ARGUMENT)
            } else {
                Ok(())
            })
        };
        // SAFETY: this only has its code, its stack and its variables, which are above.
        let answer = unsafe { call(ENTER, [space, address]) };
        assert_eq!(answer.map(drop), expected, "step {step}, enter {space:#x} {address:#x}: {guest:x?}");
        let Ok(reason) = answer.map(Reason) else { return false };
        let is_known = match reason {
            Reason::CALL | Reason::MEMORY => true,
            Reason::FAULT => guest.vector < 32,
            _ => false,
        };
        assert!(is_known, "{reason:?} {guest:x?}");
        true
    }

    /// Nobody waits for them, so at most it says that there was nobody.
    fn use_words(&mut self, number: u64, step: u32) -> bool {
        let owner = match self.random.below(4) {
            0 => self.handle(Kind::Thread),
            1 => FIRST_WOKEN,
            _ => 0,
        };
        let size = self.random.one_of([4, 4, 1, 2, 8]);
        let index = self.random.below(2);
        let [address, to] = [index, self.random.below(2)].map(|index| match self.random.below(16) {
            0 => [0, UPPER_PART.start, 1 << 47, u64::MAX - 3][self.random.below(4) as usize],
            _ => WORDS.address(index),
        });
        let is_there = |address| (0..2).any(|index| address == WORDS.address(index));
        let count = self.random.next() >> self.random.below(64);
        let value = match self.random.below(4) {
            0 => 1,
            _ if size == 8 => 7 | 7 << 32,
            _ => 7,
        };
        let has_right_owner = match owner {
            0 | FIRST_WOKEN => Ok(()),
            owner => self.check(owner, &[Kind::Thread], Rights::WAIT),
        };
        let expected = if number == REQUEUE && ![1, 2, 4, 8].contains(&size) {
            Err(Error::BAD_ARGUMENT)
        } else if has_right_owner.is_err() {
            has_right_owner
        } else if !is_there(address) {
            Err(Error::BAD_ADDRESS)
        } else if number == WAKE {
            Ok(())
        } else if !is_there(to) || !address.is_multiple_of(size) {
            Err(Error::BAD_ADDRESS)
        } else if value == 1 {
            Err(Error::CHANGED)
        } else {
            Ok(())
        };
        let arguments = match number {
            WAKE => [address, count, owner, 0, 0, 0],
            _ => [address, value, size, count, to, owner],
        };
        // SAFETY: nobody waits.
        let answer = unsafe { call(number, arguments) };
        let expected = expected.map(|()| 0);
        assert_eq!(answer, expected, "step {step}, call {number} {arguments:x?}");
        answer.is_ok()
    }
}

/// Handles that all the threads use. Any of them can close one while another uses it.
static SHARED: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];

/// One that all of them use too, if there is any.
static DEVICE: AtomicU32 = AtomicU32::new(0);

/// mov ecx, 5000000; dec ecx; jnz -2; mov eax, EXIT; xor edi, edi; syscall
const CHILD: [u8; 18] =
    [0xb9, 0x40, 0x4b, 0x4c, 0, 0xff, 0xc9, 0x75, 0xfc, 0xb8, EXIT as u8, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05];

/// Threads of this program, besides the first one.
const OTHERS: u64 = 5;

pub fn call_at_once(seed: u64, process: Handle, space: Handle, device: Option<Handle>) {
    DEVICE.store(device.map_or(0, |device| device.0), Ordering::Relaxed);
    // Programs that only exist for a few milliseconds, in a space where they can lose their code at
    // any moment. They do not last more because nobody could end them after this one.
    let code = create_memory(4 * PAGE).expect("there is memory");
    map(space, HERE, code, 0, PAGE, RW).expect("nothing uses these addresses");
    // SAFETY: it is there, and nothing else uses it.
    unsafe {
        (HERE as *mut [u8; CHILD.len()]).write(CHILD);
        unmap(space, HERE, PAGE).expect("it is there");
    }
    let child_space = create_space().expect("there is memory");
    map(child_space, HERE, code, 0, PAGE, RX).expect("the space is empty");
    let children = [(); 4].map(|()| create_process(child_space).expect("there is memory"));
    for (place, handle) in SHARED.iter().zip([code, child_space].into_iter().chain(children)) {
        place.store(handle.0, Ordering::Relaxed);
    }
    for number in 1..=OTHERS {
        // Where they still see it when they run others.
        let stack = UPPER_PART.start + 0x5000_0000 + number * 2 * STACK_SIZE;
        start_second(process, space, stack, call_without_end, seed << 8 | number);
    }
    // Sometimes, some thread ends the program, or starts another one where there is nothing.
    if seed.is_multiple_of(2) {
        SHARED[30].store(process.0, Ordering::Relaxed);
    }
    close(space).expect("it is its own");
    call_without_end(seed << 8, 0)
}

extern "sysv64" fn call_without_end(seed: u64, _: u64) -> ! {
    let mut random = Random(seed);
    let mut letter = Letter::EMPTY;
    let mut guest = Guest::default();
    let any = |random: &mut Random| &SHARED[random.below(SHARED.len() as u64) as usize];
    let keep = |random: &mut Random, handle: Handle| {
        if handle.0 != 0 {
            close(Handle(any(random).swap(handle.0, Ordering::Relaxed))).ok();
        }
    };
    loop {
        let [first, second] = [(); 2].map(|()| u64::from(any(&mut random).load(Ordering::Relaxed)));
        let address = HERE + random.below(4) * PAGE;
        let size = (1 + random.below(600)) * PAGE;
        let access = random.one_of([1, 3, 5]);
        let number = match 1 + random.below(LAST_CALL) {
            EXIT | LOG | EXIT_THREAD => continue,
            // Only a few: those that can create others would be left without any.
            CLOSE | KILL if random.below(8) > 0 => continue,
            START_THREAD if random.below(4) > 0 => continue,
            number => number,
        };
        // Some wait for as long as they can: another thread, or the end, will come.
        let limit = match random.below(8) {
            0 => NEVER,
            1..4 => after(random.below(1 << 20)),
            _ => NOW,
        };
        letter.write(&[1; 100], &[Handle(second as u32)][..random.below(2) as usize]);
        let word = WORDS.address(random.below(2));
        let list = [
            on(ConditionKind(1 + random.below(5) as u32), Handle(first as u32)),
            not_same(&WORDS.0[random.below(2) as usize], 7, Handle(0)),
            on(ConditionKind(1 + random.below(5) as u32), Handle(second as u32)),
        ];
        let group = if random.below(4) == 0 { second } else { 0 };
        let device: u64 = match DEVICE.load(Ordering::Relaxed) {
            0 => first,
            device => device.into(),
        };
        let mut addresses = [0u64; 4];
        let arguments = match number {
            LOOK_AT_DEVICE => [device, 4 * random.below(1 << 10), 0, 0, 0, 0],
            DRIVE | GET_REGISTERS | LISTEN | READ_PORT | WRITE_PORT => [device, 0, 0, 0, 0, 0],
            // Nobody orders it to copy anything.
            LEND => [device, second, 0, size.min(4 * PAGE), RW.0.into(), addresses.as_mut_ptr() as u64],
            COPY => {
                // Those that this kind of object can have.
                let rights = Rights::ALL.0 >> random.below(8);
                [first, rights.into(), 0, 0, 0, 0]
            }
            CREATE_EVENT => [random.below(2), 0, 0, 0, 0, 0],
            SEND | RECEIVE | CALL | REPLY => [first, &raw mut letter as u64, limit, 0, 0, 0],
            WAIT => [random.below(2), list.as_ptr() as u64, 1 + random.below(3), limit, 0, 0],
            ENTER => {
                // The same as the children do, or a single instruction, or it goes on where it was.
                if random.below(4) > 0 {
                    let rflags = if random.below(4) > 0 { 1 << 8 } else { 0 };
                    guest.registers = Registers { rip: address, rflags, ..Registers::default() };
                }
                [first, &raw mut guest as u64, 0, 0, 0, 0]
            }
            WAKE => [word, random.below(3), [0, FIRST_WOKEN, first][random.below(3) as usize], 0, 0, 0],
            REQUEUE => {
                [word, 7, 4, random.below(2) | random.below(3) << 32, WORDS.address(random.below(2)), 0]
            }
            CREATE_MEMORY => [size, group, 0, 0, 0, 0],
            CREATE_SPACE | CREATE_GROUP => [group, 0, 0, 0, 0, 0],
            CREATE_PROCESS | CLONE => [first, group, 0, 0, 0, 0],
            SET_LIMIT => {
                let limit = if random.below(2) == 0 { NO_LIMIT } else { random.below(1 << 22) };
                [first, random.below(2), limit, 0, 0, 0]
            }
            LOOK_AT_GROUP => [first, random.below(2), random.below(2), 0, 0, 0],
            MAP => {
                let access = access | random.one_of([0, COPIED, COPIED, OMITTED, ZEROED]);
                [first, address, second, 0, size.min(4 * PAGE), access]
            }
            UNMAP => [first, address, size, 0, 0, 0],
            START_THREAD => [first, HERE, 0, 0, if size > 300 * PAGE { second } else { 0 }, random.below(2)],
            _ => [first, 0, 0, 0, 0, 0],
        };
        // SAFETY: at worst, the program ends.
        let answer = unsafe { call(number, arguments) };
        let Ok(value) = answer else { continue };
        match number {
            COPY | CREATE_MEMORY | CREATE_SPACE | CREATE_PROCESS | START_THREAD | CREATE_EVENT | CLONE
            | CREATE_GROUP | GET_REGISTERS | LISTEN | LEND => keep(&mut random, Handle(value as u32)),
            CREATE_CHANNEL => {
                let sides = [value as u32, (value >> 32) as u32].map(Handle);
                sides.into_iter().for_each(|side| keep(&mut random, side));
            }
            RECEIVE | CALL => {
                keep(&mut random, Handle(value as u32));
                let handles = letter.handles;
                let count = letter.handles().len();
                handles[..count].iter().for_each(|handle| keep(&mut random, *handle));
            }
            _ => (),
        }
    }
}
