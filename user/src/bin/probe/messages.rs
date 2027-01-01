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

//! Sends messages to itself and to other programs, and answers them.

use core::sync::atomic::{AtomicU32, Ordering};

use alisio_abi::program::*;
use system::messages::*;
use system::objects::*;
use system::waits::{after, now, on, wait_any, wait_for};
use system::{call, exit, log};

use crate::objects::{self, HERE, PAGE, RW, THERE, code, start_child};
use crate::random::Random;
use crate::team::{MS, close_all, soon};
use system::threads::{Own, Team};

pub fn use_them(process: Handle, space: Handle) {
    check_letters();
    check_limits();
    check_handles(process);
    check_memory(space);
    check_closing();
    check_nesting();
    check_circles();
    make_circles(process, space);
    check_calls(process, space);
    check_other_programs(space);
    log!("self-test: every message arrived once, whole and in order");
}

fn letter(bytes: &[u8], handles: &[Handle]) -> Letter {
    let mut letter = Letter::EMPTY;
    letter.write(bytes, handles);
    letter
}

fn is_ready(kind: ConditionKind, handle: Handle) -> bool {
    match wait_any(&[on(kind, handle)], NOW) {
        Ok(0) => true,
        Err(Error::TIMED_OUT) => false,
        result => panic!("{result:?}"),
    }
}

/// `receive`, without waiting nor anything to answer.
fn take(channel: Handle, letter: &mut Letter) -> Result<(), Error> {
    receive(channel, letter, NOW).map(|reply| assert_eq!(reply, None))
}

fn check_letters() {
    let [left, right] = create_channel().expect("there is memory");
    assert_ne!(left, right);
    let mut received = Letter::EMPTY;
    assert_eq!(take(right, &mut received), Err(Error::TIMED_OUT));
    let start = now();
    assert_eq!(receive(right, &mut received, after(2 * MS)), Err(Error::TIMED_OUT));
    assert!(now() >= start + 2 * MS);
    let mut contents = [0; Letter::MAX_LEN + 8];
    contents.iter_mut().enumerate().for_each(|(i, byte)| *byte = (i * 7 + i / 256) as u8);
    let sizes = [0, 1, 7, 4024, 4025, Letter::MAX_LEN];
    for (i, size) in sizes.into_iter().enumerate() {
        assert_eq!(send(left, &letter(&contents[i..i + size], &[])), Ok(()));
    }
    assert_eq!(send(right, &letter(b"the other way", &[])), Ok(()));
    received.bytes.fill(0xaa);
    received.handles.fill(Handle(5));
    for (i, size) in sizes.into_iter().enumerate() {
        assert_eq!(take(right, &mut received), Ok(()));
        assert!(received.bytes() == &contents[i..i + size], "message {i}");
        assert!(received.handles == [Handle(0); Letter::MAX_HANDLES]);
        let rest = received.bytes.get(4090);
        assert!(size > 4000 || rest == Some(&0xaa), "it wrote more than there was");
    }
    assert_eq!(take(right, &mut received), Err(Error::TIMED_OUT));
    assert_eq!(take(left, &mut received), Ok(()));
    assert_eq!(received.bytes(), b"the other way");
    close_all([left, right]);
}

fn check_limits() {
    let [left, right] = create_channel().expect("there is memory");
    let mut received = Letter::EMPTY;
    for number in 0..MAX_QUEUED {
        assert!(is_ready(ConditionKind::ROOM, left));
        assert_eq!(send(left, &letter(&[number as u8], &[])), Ok(()));
    }
    let memory = create_memory(PAGE).expect("there is memory");
    assert_eq!(send(left, &letter(b"more", &[memory])), Err(Error::FULL));
    assert_eq!(ask(left, &mut letter(b"more", &[memory]), NEVER), Err(Error::FULL));
    assert!(!is_ready(ConditionKind::ROOM, left) && is_ready(ConditionKind::ROOM, right));
    assert!(is_ready(ConditionKind::MESSAGE, right) && !is_ready(ConditionKind::MESSAGE, left));
    assert_eq!(take(right, &mut received), Ok(()));
    assert!(is_ready(ConditionKind::ROOM, left));
    assert_eq!(send(left, &letter(b"m", &[memory])), Ok(()), "it was still here");
    for number in (1..MAX_QUEUED as u8).chain(*b"m") {
        assert_eq!(take(right, &mut received), Ok(()));
        assert_eq!(received.bytes(), [number]);
    }
    assert_eq!(received.handles().len(), 1);

    let bad_argument = Err(Error::BAD_ARGUMENT);
    let empty = Letter::EMPTY;
    assert_eq!(send(left, &Letter { len: Letter::MAX_LEN as u32 + 1, ..empty.clone() }), bad_argument);
    assert_eq!(send(left, &Letter { len: u32::MAX, ..empty.clone() }), bad_argument);
    assert_eq!(send(left, &Letter { count: 17, ..empty.clone() }), bad_argument);
    assert_eq!(send(left, &Letter { count: u32::MAX, ..empty }), bad_argument);
    assert_eq!(take(right, &mut received), Err(Error::TIMED_OUT));
    close_all([left, right, received.handles[0]]);
}

/// Whether this program has it.
fn is_open(handle: Handle) -> bool {
    copy(handle, Rights::NONE).inspect(|copy| close(*copy).expect("it is open")).is_ok()
}

fn check_handles(process: Handle) {
    let [left, right] = create_channel().expect("there is memory");
    let mut received = Letter::EMPTY;
    let memories = [(); 15].map(|()| create_memory(PAGE).expect("there is memory"));
    let weak = copy(memories[0], Rights::READ.and(Rights::SEND)).expect("there are fewer");
    let mut all = [weak; 16];
    all[1..].copy_from_slice(&memories);
    assert_eq!(send(left, &letter(b"all", &all)), Ok(()));
    for handle in all {
        assert_eq!(close(handle), Err(Error::BAD_HANDLE), "it is not here any more");
    }
    assert_eq!(take(right, &mut received), Ok(()));
    let received = <[Handle; 16]>::try_from(received.handles()).expect("they are all there");
    assert_eq!(copy(received[0], Rights::READ), Err(Error::NO_PERMISSION), "with the same rights");
    received[1..].iter().for_each(|handle| assert!(is_open(*handle)));

    // If anything is wrong, they all stay.
    let [good, other] = [received[1], received[2]];
    let not_to_send = copy(good, first_rights::MEMORY.without(Rights::SEND)).expect("there are fewer");
    for (last, error) in [
        (good, Error::BAD_HANDLE), // twice
        (Handle(0), Error::BAD_HANDLE),
        (Handle(other.0 ^ 1 << 20), Error::BAD_HANDLE),
        (not_to_send, Error::NO_PERMISSION),
        (left, Error::BAD_ARGUMENT),
        (right, Error::BAD_ARGUMENT),
    ] {
        assert_eq!(send(left, &letter(b"", &[good, other, last])), Err(error), "{last:?}");
        assert_eq!(ask(left, &mut letter(b"", &[good, other, last]), NEVER), Err(error), "{last:?}");
        assert!([good, other, left, right].into_iter().all(is_open));
    }
    assert!(!is_ready(ConditionKind::MESSAGE, right));
    // Nobody waits for that long, so nothing was sent.
    let mut question = letter(b"question", &[good, other]);
    assert_eq!(ask(left, &mut question, NOW), Err(Error::TIMED_OUT));
    assert_eq!((question.bytes(), question.handles()), (&b"question"[..], &[good, other][..]));
    assert!([good, other].into_iter().all(is_open) && !is_ready(ConditionKind::MESSAGE, right));

    let without = |right| copy(left, first_rights::CHANNEL.without(right)).expect("there are fewer");
    let denied = Err(Error::NO_PERMISSION);
    let mut any = Letter::EMPTY;
    assert_eq!(send(without(Rights::WRITE), &any), denied);
    assert_eq!(ask(without(Rights::WRITE), &mut any, NOW), denied);
    assert_eq!(take(without(Rights::READ), &mut any), denied);
    for not_channel in [good, process] {
        let wrong = Err(Error::WRONG_OBJECT);
        assert_eq!(send(not_channel, &any), wrong);
        assert_eq!(ask(not_channel, &mut any, NOW), wrong);
        assert_eq!(take(not_channel, &mut any), wrong);
        assert_eq!(answer(not_channel, &any), wrong);
    }
}

/// Letters that are not all there.
fn check_memory(space: Handle) {
    let [left, right] = create_channel().expect("there is memory");
    let memory = create_memory(2 * PAGE).expect("there is memory");
    map(space, HERE, memory, 0, 2 * PAGE, RW).expect("nothing uses these addresses");
    map(space, THERE, memory, 0, 2 * PAGE, Rights::READ).expect("nothing uses these addresses");
    // Only the start of a letter, with a few bytes, at the end of the memory.
    let start = HERE + 2 * PAGE - 80;
    // SAFETY: that memory is only for this, and anything is valid there.
    unsafe {
        (start as *mut [u32; 2]).write([8, 0]);
        ((start + 72) as *mut [u8; 8]).write(*b"together");
    }
    // SAFETY: the kernel checks what it reads and what it writes.
    let try_with = |number, address| unsafe { call(number, [right.0.into(), address, NOW]) }.map(drop);
    // SAFETY: as above.
    let send_from = |address| unsafe { call(SEND, [left.0.into(), address]) }.map(drop);
    assert_eq!(send_from(start), Ok(()), "what it has is there");
    let bad_address = Err(Error::BAD_ADDRESS);
    for address in [HERE - 4, THERE + 2 * PAGE, 0, 1 << 47, u64::MAX] {
        assert_eq!(send_from(address), bad_address, "{address:#x}");
    }
    for address in [start, THERE, HERE - 4, code(), 0, 1 << 47, u64::MAX - 100] {
        assert_eq!(try_with(RECEIVE, address), bad_address, "{address:#x}");
        assert_eq!(try_with(CALL, address), bad_address, "{address:#x}");
    }
    assert!(is_ready(ConditionKind::MESSAGE, right), "nobody has taken it");
    // Across two pages.
    let place = HERE + PAGE - 74;
    assert_eq!(try_with(RECEIVE, place), Ok(()));
    // SAFETY: as above.
    let bytes = unsafe { ((place + 72) as *const [u8; 8]).read() };
    assert_eq!(&bytes, b"together");
    // SAFETY: nothing is using it.
    unsafe {
        unmap(space, HERE, 2 * PAGE).expect("it is there");
        unmap(space, THERE, 2 * PAGE).expect("it is there");
    }
    close_all([left, right, memory]);
}

fn check_closing() {
    let [left, right] = create_channel().expect("there is memory");
    let same = copy(left, first_rights::CHANNEL).expect("the same rights");
    send(left, &letter(b"last words", &[])).expect("there is room");
    close(left).expect("it is open");
    assert!(!is_ready(ConditionKind::CLOSED, right), "there is another handle");
    close(same).expect("it is open");
    assert!(is_ready(ConditionKind::CLOSED, right) && is_ready(ConditionKind::ROOM, right));
    let mut received = Letter::EMPTY;
    assert_eq!(take(right, &mut received), Ok(()));
    assert_eq!(received.bytes(), b"last words");
    assert!(is_ready(ConditionKind::MESSAGE, right), "there will not be any more");
    assert_eq!(receive(right, &mut received, NEVER), Err(Error::CLOSED));
    let memory = create_memory(PAGE).expect("there is memory");
    assert_eq!(send(right, &letter(b"", &[memory])), Err(Error::CLOSED));
    assert_eq!(ask(right, &mut letter(b"", &[memory]), NEVER), Err(Error::CLOSED));
    close_all([memory, right]);
}

/// Channels inside of channels. The last handle frees them all.
fn check_nesting() {
    let [mut last, first] = create_channel().expect("there is memory");
    for _ in 0..5000 {
        let [left, right] = create_channel().expect("there is memory");
        send(last, &letter(b"another one", &[right])).expect("there is room");
        close(last).expect("it is open");
        last = left;
    }
    let [other, end] = create_channel().expect("there is memory");
    assert_eq!(send(other, &letter(b"", &[first])), Err(Error::BAD_ARGUMENT), "it would take too long");
    assert!(!is_ready(ConditionKind::CLOSED, last));
    close(first).expect("it is open");
    assert!(is_ready(ConditionKind::CLOSED, last), "the last one is closed too");
    close_all([last, other, end]);
}

/// Nobody could ever receive a channel that is inside itself, so it would never go away.
fn check_circles() {
    let sides = [(); 3].map(|()| create_channel().expect("there is memory"));
    let put = |inside: usize, outside: usize| {
        let given = copy(sides[inside][1], first_rights::CHANNEL).expect("the same rights");
        let result = send(sides[outside][0], &letter(b"", &[given]));
        assert_eq!(is_open(given), result.is_err());
        if result.is_err() {
            assert_eq!(ask(sides[outside][0], &mut letter(b"", &[given]), NEVER), result.map(drop));
            close(given).expect("it is open");
        }
        result
    };
    assert_eq!([put(1, 0), put(0, 1)], [Ok(()), Err(Error::BAD_ARGUMENT)]);
    assert_eq!([put(0, 2), put(2, 1)], [Ok(()), Err(Error::BAD_ARGUMENT)]);
    let mut received = Letter::EMPTY;
    take(sides[2][1], &mut received).expect("it is there");
    close(received.handles[0]).expect("it is open");
    assert_eq!([put(2, 1), put(0, 2)], [Ok(()), Err(Error::BAD_ARGUMENT)]);
    close_all(sides.into_iter().flatten());
}

/// The same, with several threads that put any channel in any other. If some were inside themselves, this
/// program would leave them behind.
fn make_circles(process: Handle, space: Handle) {
    const COUNT: usize = 4;
    static SIDES: [[AtomicU32; 2]; COUNT] = [const { [const { AtomicU32::new(0) }; 2] }; COUNT];
    static REFUSED: AtomicU32 = AtomicU32::new(0);
    static LEFT_INSIDE: AtomicU32 = AtomicU32::new(0);
    for place in &SIDES {
        let sides = create_channel().expect("there is memory");
        place.iter().zip(sides).for_each(|(place, side)| place.store(side.0, Ordering::Relaxed));
    }
    fn side(channel: u64, side: u64) -> Handle {
        Handle(SIDES[channel as usize][side as usize].load(Ordering::Relaxed))
    }
    let work = |own: Own| {
        let mut random = Random(own.number);
        let mut received = Letter::EMPTY;
        for _ in 0..2000 {
            let (outside, inside) = (random.below(COUNT as u64), random.below(COUNT as u64));
            let (from, sent) = (side(outside, random.below(2)), side(inside, random.below(2)));
            if random.below(3) == 0 {
                match take(from, &mut received) {
                    Ok(()) => close(received.handles[0]).expect("it is open"),
                    result => assert_eq!(result, Err(Error::TIMED_OUT)),
                }
            } else if outside != inside {
                let given = copy(sent, first_rights::CHANNEL).expect("the same rights");
                let result = send(from, &letter(b"", &[given]));
                if result.is_err() {
                    close(given).expect("it is open");
                }
                match result {
                    Err(Error::BAD_ARGUMENT) => _ = REFUSED.fetch_add(1, Ordering::Relaxed),
                    Ok(()) => _ = LEFT_INSIDE.fetch_add(1, Ordering::Relaxed),
                    result => assert_eq!(result, Err(Error::FULL)),
                }
            }
        }
    };
    let mut team = Team::new(process, space, 3);
    (0..3).for_each(|number| _ = team.start(work, number));
    team.join();
    let counts = [&REFUSED, &LEFT_INSIDE].map(|count| count.load(Ordering::Relaxed));
    log!("{} channels went inside others, and {} could not", counts[1], counts[0]);
    assert!(counts.iter().all(|count| *count > 100), "{counts:?}");
    close_all(SIDES.iter().flatten().map(|side| Handle(side.load(Ordering::Relaxed))));
}

/// What the threads of the calls need.
static CHANNELS: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

fn channel(index: usize) -> Handle {
    Handle(CHANNELS[index].load(Ordering::Relaxed))
}

/// The question arrives, but there is no answer.
fn ask_without_answer(limit: u64, error: Error) {
    let memory = create_memory(PAGE).expect("there is memory");
    let mut question = letter(b"question", &[memory]);
    assert_eq!(ask(channel(0), &mut question, limit), Err(error));
    assert_eq!((question.bytes(), question.handles()), (&[][..], &[][..]), "it was sent");
    assert_eq!(close(memory), Err(Error::BAD_HANDLE));
}

fn check_calls(process: Handle, space: Handle) {
    let mut team = Team::new(process, space, 32);
    let sides = [create_channel().expect("there is memory"), create_channel().expect("there is memory")];
    for (place, handle) in CHANNELS.iter().zip(sides.as_flattened()) {
        place.store(handle.0, Ordering::Relaxed);
    }
    let [[client, server], _] = sides;
    // Two threads: the second one answers what the first one sends to it.
    let first = |_: Own| {
        let mut letter = Letter::EMPTY;
        let reply = receive(channel(1), &mut letter, soon()).expect("it comes").expect("it is a call");
        letter.write(b"for you", &[reply]);
        send(channel(2), &letter).expect("there is room");
    };
    let second = |_: Own| {
        let mut letter = Letter::EMPTY;
        assert_eq!(receive(channel(3), &mut letter, soon()), Ok(None));
        let memory = create_memory(PAGE).expect("there is memory");
        let reply = letter.handles()[0];
        letter.write(b"answer", &[memory]);
        assert_eq!(answer(reply, &letter), Ok(()));
        assert_eq!(answer(reply, &letter), Err(Error::BAD_HANDLE), "only once");
    };
    team.start(first, 0);
    team.start(second, 0);
    let mut own = letter(b"question", &[]);
    assert_eq!(ask(client, &mut own, soon()), Ok(()));
    assert_eq!(own.bytes(), b"answer");
    close(own.handles()[0]).expect("it came with the answer");
    team.join();

    // Whoever does not wait any more does not get an answer.
    let impatient = |Own { number: limit, .. }: Own| ask_without_answer(after(limit), Error::TIMED_OUT);
    team.start(impatient, 30 * MS);
    let mut received = Letter::EMPTY;
    let reply = receive(server, &mut received, soon()).expect("it comes").expect("it is a call");
    assert_eq!(copy(reply, Rights::NONE), Err(Error::NO_PERMISSION));
    wait_for(ConditionKind::CLOSED, reply, soon()).expect("it gives up");
    let memory = create_memory(PAGE).expect("there is memory");
    assert_eq!(answer(reply, &letter(b"late", &[memory])), Err(Error::CLOSED));
    close_all([memory, reply]);

    // Without anybody who can answer, there is nothing to wait for.
    let abandoned = |_: Own| ask_without_answer(soon(), Error::CLOSED);
    let interrupted = |_: Own| ask_without_answer(soon(), Error::INTERRUPTED);
    team.start(abandoned, 0);
    let reply = receive(server, &mut received, soon()).expect("it comes").expect("it is a call");
    assert!(!is_ready(ConditionKind::CLOSED, reply));
    close(reply).expect("it is open");
    let thread = team.start(interrupted, 0);
    let reply = receive(server, &mut received, soon()).expect("it comes").expect("it is a call");
    system::waits::interrupt(thread).expect("it is a thread");
    wait_for(ConditionKind::CLOSED, reply, soon()).expect("it does not wait any more");
    close(reply).expect("it is open");
    // Nobody has received it yet, and nobody will.
    team.start(abandoned, 0);
    wait_for(ConditionKind::MESSAGE, server, soon()).expect("it asks");
    close(server).expect("it is open");
    team.join();
    close_all([client, channel(2), channel(3)]);
}

fn check_other_programs(space: Handle) {
    let [client, server] = create_channel().expect("there is memory");
    let child = start_child(space, objects::ANSWERS, 0, Some(server));
    let mut own = Letter::EMPTY;
    for round in 0..50u8 {
        let memory = create_memory(PAGE).expect("there is memory");
        own.write(&[round, 2, 3, 4], &[memory]);
        assert_eq!(ask(client, &mut own, soon()), Ok(()));
        assert_eq!(own.bytes(), [4, 3, 2, round]);
        close(own.handles()[0]).expect("it came back");
    }
    close(client).expect("it is open");
    wait_for(ConditionKind::ENDED, child, soon()).expect("nobody else has the channel");
    assert_eq!(status(child), Ok(Status::exited(50)));
    close(child).expect("it is open");

    // It ends with the call in its hands, and with others on their way.
    let [client, server] = create_channel().expect("there is memory");
    let child = start_child(space, objects::IGNORES, 0, Some(server));
    let mut own = Letter::EMPTY;
    assert_eq!(ask(client, &mut own, soon()), Err(Error::CLOSED));
    assert_eq!(ask(client, &mut own, soon()), Err(Error::CLOSED));
    wait_for(ConditionKind::ENDED, child, soon()).expect("it has nothing to do");
    close_all([client, child]);
}

pub fn answer_all(channel: Handle) -> ! {
    let mut letter = Letter::EMPTY;
    let mut count = 0;
    loop {
        match receive(channel, &mut letter, soon()) {
            Ok(reply) => {
                let len = letter.len as usize;
                letter.bytes[..len].reverse();
                answer(reply.expect("it is a call"), &letter).expect("it waits for this");
                count += 1;
            }
            Err(Error::CLOSED) => exit(count),
            Err(error) => panic!("{error:?}"),
        }
    }
}

pub fn ignore(channel: Handle) {
    receive(channel, &mut Letter::EMPTY.clone(), soon()).expect("it comes").expect("it is a call");
}

/// In a channel of its own, if there is no other.
pub fn wait_for_answer(given: Handle) {
    let own = create_channel().expect("there is memory");
    let client = if given.0 == 0 { own[0] } else { given };
    ask(client, &mut Letter::EMPTY.clone(), NEVER).expect("nobody answers");
}
