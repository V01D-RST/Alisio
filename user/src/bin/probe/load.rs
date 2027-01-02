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

//! Threads that wait for each other in every way, and who has the CPU meanwhile. When somebody is
//! not told about something, its wait ends with an error.

use core::hint::spin_loop;
use core::ops::RangeInclusive;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use alisio_abi::program::*;
use system::groups::OWN;
use system::log;
use system::messages::*;
use system::objects::*;
use system::waits::*;

use crate::objects::{HERE, PAGE, RW, SHARES, THERE, start_child_in};
use crate::random::Random;
use crate::team::{MS, Mutex, SECOND, Signal, close_all, move_to_line, sleep, soon};
use system::threads::{Own, Team};

pub fn share(seed: u64, process: Handle, space: Handle) {
    let start = now();
    let mut team = Team::new(process, space, 32);
    take_turns(&mut team);
    fill_and_empty(&mut team);
    dine(&mut team);
    stream(&mut team);
    ask_and_answer(&mut team, seed);
    share_with_another(space);
    drop(team);
    log!("self-test: nobody was forgotten in {} ms", (now() - start) / MS);
}

/// Handles and numbers that the threads of a test share.
static HANDLES: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];
static NUMBERS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

fn handle(index: usize) -> Handle {
    Handle(HANDLES[index].load(Ordering::Relaxed))
}

fn set_handles(handles: &[Handle]) {
    HANDLES.iter().zip(handles).for_each(|(place, handle)| place.store(handle.0, Ordering::Relaxed));
    NUMBERS.iter().for_each(|number| number.store(0, Ordering::Relaxed));
}

fn active(event: Handle) -> Condition {
    on(ConditionKind::ACTIVE, event)
}

/// Pairs of threads that go on one after the other.
fn take_turns(team: &mut Team) {
    const TURNS: u64 = 1000;
    let events = [(); 6].map(|()| create_event(0).expect("there is memory"));
    set_handles(&events);
    let play = |Own { number, .. }: Own| {
        let (own, other) = (handle(number as usize), handle(number as usize ^ 1));
        for turn in 0..TURNS {
            if number % 2 == 1 || turn > 0 {
                // Sometimes with something else in the list, that never comes.
                let list = [active(own), on(ConditionKind::ENDED, own)];
                let result = match turn % 3 {
                    0 => wait_all(&[active(own); 2], soon()).map(|()| 0),
                    1 => wait_any(&list[..1], soon()),
                    _ => wait_any(&[active(own); 3], soon()),
                };
                assert_eq!(result, Ok(0), "turn {turn} never came");
            }
            let count = NUMBERS[number as usize / 2].fetch_add(1, Ordering::Relaxed);
            assert_eq!(count, turn * 2 + number % 2, "it was not its turn");
            signal(other).expect("it is an event");
        }
    };
    (0..6).for_each(|number| _ = team.start(play, number));
    team.join();
    close_all(events);
}

static MUTEX: Mutex = Mutex::new();
static NOT_EMPTY: Signal = Signal::new();
static NOT_FULL: Signal = Signal::new();

/// Some threads leave numbers in a small place, and others take them.
fn fill_and_empty(team: &mut Team) {
    const EACH: u64 = 700;
    const SIZE: u64 = 3;
    set_handles(&[]);
    let [len, sum, ..] = &NUMBERS;
    let fill = |own: Own| {
        let [len, _, places @ ..] = &NUMBERS;
        for i in 0..EACH {
            MUTEX.lock(own.me);
            while len.load(Ordering::Relaxed) == SIZE {
                NOT_FULL.wait(&MUTEX, own.me);
            }
            // Only the mutex makes this right.
            let before = len.load(Ordering::Relaxed);
            places[before as usize].store(own.number + i, Ordering::Relaxed);
            len.store(before + 1, Ordering::Relaxed);
            NOT_EMPTY.tell_one();
            MUTEX.unlock();
        }
    };
    let empty = |own: Own| {
        let [len, sum, places @ ..] = &NUMBERS;
        for i in 0..EACH {
            MUTEX.lock(own.me);
            while len.load(Ordering::Relaxed) == 0 {
                NOT_EMPTY.wait(&MUTEX, own.me);
            }
            let after = len.load(Ordering::Relaxed) - 1;
            let value = places[after as usize].load(Ordering::Relaxed);
            sum.store(sum.load(Ordering::Relaxed) + value, Ordering::Relaxed);
            len.store(after, Ordering::Relaxed);
            match i % 2 {
                0 => NOT_FULL.tell_one(),
                _ => NOT_FULL.tell_all(&MUTEX, own.me),
            }
            MUTEX.unlock();
        }
    };
    for number in 0..4 {
        team.start_with(fill, number * 10_000, None, number == 0);
        team.start_with(empty, 0, None, number == 1);
    }
    team.join();
    let expected = (0..4).map(|number| number * 10_000 * EACH + EACH * (EACH - 1) / 2).sum();
    assert_eq!((len.load(Ordering::Relaxed), sum.load(Ordering::Relaxed)), (0, expected));
}

/// Each one needs two things at once, and shares each of them with a neighbour. If they took them
/// one by one, sooner or later all would have one and wait for the other.
fn dine(team: &mut Team) {
    const COUNT: usize = 5;
    static IS_TAKEN: [AtomicBool; COUNT] = [const { AtomicBool::new(false) }; COUNT];
    let forks = [(); COUNT].map(|()| create_event(0).expect("there is memory"));
    set_handles(&forks);
    forks.iter().for_each(|fork| signal(*fork).expect("it is an event"));
    let eat = |own: Own| {
        let both = [own.number as usize, (own.number as usize + 1) % COUNT];
        for _ in 0..400 {
            wait_all(&both.map(|fork| active(handle(fork))), soon()).expect("the others end soon");
            assert!(both.iter().all(|fork| !IS_TAKEN[*fork].swap(true, Ordering::AcqRel)));
            (0..50).for_each(|_| spin_loop());
            both.iter().for_each(|fork| IS_TAKEN[*fork].store(false, Ordering::Release));
            both.iter().for_each(|fork| signal(handle(*fork)).expect("it is an event"));
        }
    };
    (0..COUNT as u64).for_each(|number| _ = team.start(eat, number));
    team.join();
    assert_eq!(wait_all(&forks.map(active), NOW), Ok(()), "they left them all");
    close_all(forks);
}

fn send_when_there_is_room(channel: Handle, letter: &Letter) {
    while let Err(error) = send(channel, letter) {
        assert_eq!(error, Error::FULL);
        wait_for(ConditionKind::ROOM, channel, soon()).expect("somebody receives");
    }
}

/// Several threads send faster than others receive.
fn stream(team: &mut Team) {
    const EACH: u64 = 1500;
    let sides = create_channel().expect("there is memory");
    set_handles(&sides);
    let produce = |own: Own| {
        let mut letter = Letter::EMPTY;
        for i in 0..EACH {
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&own.number.to_le_bytes());
            bytes[8..].copy_from_slice(&i.to_le_bytes());
            letter.write(&bytes, &[]);
            if i % 16 == 0 {
                letter.write(&bytes, &[create_event(0).expect("there is memory")]);
            }
            send_when_there_is_room(handle(0), &letter);
        }
        if NUMBERS[0].fetch_add(1, Ordering::Relaxed) == 2 {
            close(handle(0)).expect("the last one closes it");
        }
    };
    let consume = |_: Own| {
        let mut letter = Letter::EMPTY;
        let mut next = [0; 3];
        loop {
            match receive(handle(1), &mut letter, soon()) {
                Ok(reply) => assert_eq!(reply, None),
                Err(Error::CLOSED) => return,
                Err(error) => panic!("{error:?}"),
            }
            let number = |at: usize| u64::from_le_bytes(letter.bytes()[at..at + 8].try_into().unwrap());
            let (from, i) = (number(0), number(8));
            assert!(i >= next[from as usize], "{i} came after {}", next[from as usize]);
            next[from as usize] = i + 1;
            assert_eq!(letter.handles().len(), usize::from(i % 16 == 0));
            letter.handles().iter().for_each(|event| close(*event).expect("it is open"));
            NUMBERS[1].fetch_add(i, Ordering::Relaxed);
        }
    };
    for number in 0..3 {
        team.start(produce, number);
        team.start(consume, 0);
    }
    team.join();
    assert_eq!(NUMBERS[1].load(Ordering::Relaxed), 3 * EACH * (EACH - 1) / 2);
    close(sides[1]).expect("it is open");
}

/// Some ask, others answer, and somebody interrupts. Whoever gets an answer gets its own.
fn ask_and_answer(team: &mut Team, seed: u64) {
    const CLIENTS: u64 = 4;
    let sides = [create_channel().expect("there is memory"), create_channel().expect("there is memory")];
    set_handles(sides.as_flattened());
    let ask = |own: Own| {
        let mut random = Random(own.number);
        let mut letter = Letter::EMPTY;
        let mut answers = 0;
        for _ in 0..500 {
            let question = random.next();
            letter.write(&question.to_le_bytes(), &[]);
            let limit = if random.below(4) == 0 { after(random.below(MS)) } else { soon() };
            match system::messages::ask(handle(0), &mut letter, limit) {
                Ok(()) => {
                    assert_eq!(letter.bytes(), (!question).to_le_bytes(), "it is of somebody else");
                    answers += 1;
                }
                Err(Error::TIMED_OUT) => assert!(now() >= limit),
                Err(Error::INTERRUPTED | Error::CLOSED) => (),
                // Those that nobody waits for any more also take room.
                Err(Error::FULL) => match wait_for(ConditionKind::ROOM, handle(0), soon()) {
                    Ok(()) | Err(Error::INTERRUPTED) => (),
                    Err(error) => panic!("{error:?}"),
                },
                Err(error) => panic!("{error:?}"),
            }
        }
        assert!(answers > 0, "there was time for some");
        if NUMBERS[0].fetch_add(1, Ordering::Relaxed) == CLIENTS - 1 {
            close(handle(0)).expect("the last one closes it");
        }
    };
    // It works, or passes the work on to the one below.
    let serve = |own: Own| {
        let mut random = Random(own.number);
        let mut letter = Letter::EMPTY;
        loop {
            let reply = match receive(handle(1), &mut letter, soon()) {
                Ok(reply) => reply.expect("they are calls"),
                Err(Error::CLOSED) => break,
                Err(error) => panic!("{error:?}"),
            };
            match random.below(8) {
                0 => close(reply).expect("it is open"),
                1..4 => {
                    letter.handles[0] = reply;
                    letter.count = 1;
                    send_when_there_is_room(handle(2), &letter);
                }
                _ => answer_it(reply, &mut letter),
            }
        }
        if NUMBERS[1].fetch_add(1, Ordering::Relaxed) == 1 {
            close(handle(2)).expect("the last one closes it");
        }
    };
    let help = |_: Own| {
        let mut letter = Letter::EMPTY;
        while receive(handle(3), &mut letter, soon()).is_ok() {
            let reply = letter.handles()[0];
            answer_it(reply, &mut letter);
        }
    };
    team.start_in_background(help, 0);
    (0..2).for_each(|number| _ = team.start_in_background(serve, seed << 8 | number));
    let mut random = Random(seed);
    let clients = [(); CLIENTS as usize].map(|()| team.start(ask, random.next()));
    while NUMBERS[0].load(Ordering::Relaxed) < CLIENTS {
        interrupt(clients[random.below(CLIENTS) as usize]).expect("it is a thread");
        sleep(random.below(10 * MS));
    }
    team.join();
    close_all([handle(1), handle(3)]);
}

fn answer_it(reply: Handle, letter: &mut Letter) {
    let question = u64::from_le_bytes(letter.bytes().try_into().expect("it is a number"));
    letter.write(&(!question).to_le_bytes(), &[]);
    match answer(reply, letter) {
        Ok(()) => assert_eq!(close(reply), Err(Error::BAD_HANDLE)),
        Err(Error::CLOSED) => close(reply).expect("it is still open"),
        Err(error) => panic!("{error:?}"),
    }
}

const TOGETHER: u64 = 1500;

/// Two programs, and a mutex in the memory that both see.
fn share_with_another(space: Handle) {
    let memory = create_memory(PAGE).expect("there is memory");
    map(space, THERE, memory, 0, PAGE, RW).expect("nothing uses these addresses");
    let child = create_space().expect("there is memory");
    map(child, HERE, memory, 0, PAGE, RW).expect("the space is empty");
    let child = start_child_in(OWN, child, space, SHARES, 0, None);
    count_together(THERE);
    wait_for(ConditionKind::ENDED, child, soon()).expect("it does the same as this one");
    assert_eq!(status(child), Ok(Status::exited(0)));
    // SAFETY: it is there, and nobody else uses it any more.
    let count = unsafe { &*((THERE + 8) as *const AtomicU64) };
    assert_eq!(count.load(Ordering::Relaxed), 2 * TOGETHER);
    // SAFETY: nothing is using it.
    unsafe { unmap(space, THERE, PAGE) }.expect("it is there");
    close_all([memory, child]);
}

/// The word is 0 if it is free, 1 if not, and 2 if there may be somebody waiting: a thread of
/// another program has no handle to be the owner.
pub fn count_together(address: u64) {
    // SAFETY: whoever calls this has put memory there.
    let (word, count) = unsafe { (&*(address as *const AtomicU32), &*((address + 8) as *const AtomicU64)) };
    for _ in 0..TOGETHER {
        if word.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            while word.swap(2, Ordering::Acquire) != 0 {
                wait_any(&[not_same(word, 2, Handle(0))], soon()).expect("the other one ends soon");
            }
        }
        let before = count.load(Ordering::Relaxed);
        (0..20).for_each(|_| spin_loop());
        count.store(before + 1, Ordering::Relaxed);
        if word.swap(0, Ordering::Release) == 2 {
            wake(word, 1, 0).expect("it is a word");
        }
    }
}

/// How much each of these threads has done.
static LONER: AtomicU64 = AtomicU64::new(0);
static WORKER: AtomicU64 = AtomicU64::new(0);
static IS_OVER: AtomicBool = AtomicBool::new(false);

fn is_over() -> bool {
    IS_OVER.load(Ordering::Relaxed)
}

fn work_for(nanoseconds: u64, done: &AtomicU64) {
    let end = after(nanoseconds);
    while now() < end && !is_over() {
        (0..1000).for_each(|_| spin_loop());
        done.fetch_add(1, Ordering::Relaxed);
    }
}

/// There are always more important things to do than CPUs. Something that is not important only
/// goes on well while somebody important waits for it.
pub fn lend(cpus: u64, process: Handle, space: Handle) {
    go_on_at_once(process, space);
    const FOR_EVER: u64 = 100 * SECOND;
    let serve_until_the_end = |own: Own| {
        let mut letter = Letter::EMPTY;
        while let Ok(reply) = receive(handle(own.number as usize), &mut letter, soon()) {
            work_for(20 * MS, &WORKER);
            answer(reply.expect("it is a call"), &letter).expect("it waits");
        }
    };
    let ask_until_the_end = |own: Own| {
        while !is_over() {
            let channel = handle(own.number as usize);
            ask(channel, &mut Letter::EMPTY.clone(), soon()).expect("somebody answers");
        }
        close(handle(own.number as usize)).expect("only this one uses it");
    };
    // It does nothing by itself.
    let pass_on = |_: Own| {
        let mut letter = Letter::EMPTY;
        while let Ok(reply) = receive(handle(1), &mut letter, soon()) {
            ask(handle(2), &mut letter, soon()).expect("somebody answers");
            answer(reply.expect("it is a call"), &letter).expect("it waits");
        }
        close(handle(2)).expect("only this one uses it");
    };
    let work_with_mutex = |own: Own| {
        MUTEX.lock(own.me);
        NUMBERS[0].store(1, Ordering::Release);
        work_for(FOR_EVER, &WORKER);
        MUTEX.unlock();
    };
    let wait_for_mutex = |own: Own| {
        MUTEX.lock(own.me);
        MUTEX.unlock();
    };
    let work_and_answer = |own: Own| {
        work_for(FOR_EVER, &WORKER);
        answer(own.given, &Letter::EMPTY).expect("it waits");
    };
    let ask_once = |_: Own| {
        ask(handle(0), &mut Letter::EMPTY.clone(), soon()).expect("somebody answers");
        close(handle(0)).expect("only this one uses it");
    };
    // It was important while it answered, but not any more.
    let work_after_answering = |_: Own| {
        let mut letter = Letter::EMPTY;
        let reply = receive(handle(1), &mut letter, soon()).expect("it comes").expect("it is a call");
        answer(reply, &letter).expect("it waits");
        work_for(FOR_EVER, &WORKER);
    };

    let be_important = |_: Own| {
        while !is_over() {
            spin_loop();
        }
    };

    // In tenths.
    const MUCH: RangeInclusive<u64> = 40..=u64::MAX;
    const THE_SAME: RangeInclusive<u64> = 3..=30;
    let measure = |name: &str, expected: RangeInclusive<u64>, start: &dyn Fn(&mut Team)| {
        let mut team = Team::new(process, space, 32);
        let sides = [create_channel().expect("there is memory"), create_channel().expect("there is memory")];
        set_handles(sides.as_flattened());
        IS_OVER.store(false, Ordering::Relaxed);
        (0..cpus).for_each(|_| _ = team.start(be_important, 0));
        team.start_in_background(|_| work_for(FOR_EVER, &LONER), 0);
        start(&mut team);
        sleep(300 * MS);
        let read = || [&WORKER, &LONER].map(|count| count.load(Ordering::Relaxed));
        let before = read();
        sleep(1500 * MS);
        let after = read();
        IS_OVER.store(true, Ordering::Relaxed);
        team.join();
        let [worker, loner] = [0, 1].map(|i| after[i] - before[i]);
        let ratio = worker * 10 / loner.max(1);
        log!("self-test: {name}, {}.{} times what the other did", ratio / 10, ratio % 10);
        assert!(expected.contains(&ratio), "{name}: {worker} and {loner}");
        close_all([handle(1), handle(3)]);
        // Those that some of them have closed already.
        [handle(0), handle(2)].iter().for_each(|side| _ = close(*side));
    };
    measure("nobody waits", THE_SAME, &|team| {
        team.start_in_background(|_| work_for(FOR_EVER, &WORKER), 0);
    });
    measure("somebody asked", MUCH, &|team| {
        team.start_in_background(serve_until_the_end, 1);
        team.start(ask_until_the_end, 0);
    });
    measure("who was asked asked another", MUCH, &|team| {
        team.start_in_background(serve_until_the_end, 3);
        team.start_in_background(pass_on, 0);
        team.start(ask_until_the_end, 0);
    });
    measure("it has the mutex", MUCH, &|team| {
        team.start_in_background(work_with_mutex, 0);
        while NUMBERS[0].load(Ordering::Acquire) == 0 {
            sleep(MS);
        }
        team.start(wait_for_mutex, 0);
    });
    measure("a new thread will answer", MUCH, &|team| {
        team.start(ask_once, 0);
        let mut letter = Letter::EMPTY;
        let reply = receive(handle(1), &mut letter, soon()).expect("it comes");
        team.start_with(work_and_answer, 0, reply, true);
    });
    measure("it has already answered", THE_SAME, &|team| {
        team.start_in_background(work_after_answering, 0);
        team.start(ask_once, 0);
    });
    // Two wait for their turn, and it is of the one that is not important.
    let work_after_turn = |_: Own| {
        wait_any(&[not_same(&FIRST, 0, Handle(0))], soon()).expect("somebody wakes it up");
        work_for(FOR_EVER, &WORKER);
        wake(&TURN, 1, 0).expect("it is a word");
    };
    let wait_for_turn = |_: Own| {
        wait_any(&[not_same(&FIRST, 0, Handle(0))], soon()).expect("the other one ends");
    };
    measure("it was the first one", MUCH, &|team| {
        team.start_in_background(work_after_turn, 0);
        move_to_line(&FIRST, &TURN);
        team.start(wait_for_turn, 0);
        move_to_line(&FIRST, &TURN);
        assert_eq!(wake(&TURN, 1, FIRST_WOKEN), Ok(1));
    });
    log!("self-test: whoever makes others wait has what it needs");
}

static FIRST: AtomicU32 = AtomicU32::new(0);
static TURN: AtomicU32 = AtomicU32::new(0);

/// Something important does not wait until the CPU looks at who should have it.
fn go_on_at_once(process: Handle, space: Handle) {
    const TIMES: usize = 101;
    let event = create_event(0).expect("there is memory");
    set_handles(&[event]);
    let mut team = Team::new(process, space, 32);
    team.start_in_background(
        |_| {
            for i in 0..TIMES as u64 {
                NUMBERS[0].store(now(), Ordering::Release);
                signal(handle(0)).expect("it is an event");
                while NUMBERS[1].load(Ordering::Acquire) == i {
                    spin_loop();
                }
            }
        },
        0,
    );
    let mut delays = [0; TIMES];
    for (i, delay) in delays.iter_mut().enumerate() {
        wait_for(ConditionKind::ACTIVE, event, soon()).expect("it comes");
        *delay = now() - NUMBERS[0].load(Ordering::Acquire);
        NUMBERS[1].store(i as u64 + 1, Ordering::Release);
    }
    team.join();
    close(event).expect("it is open");
    delays.sort_unstable();
    let usual = delays[TIMES / 2];
    log!("self-test: something important went on after {} us", usual / 1000);
    assert!(usual < MS, "{delays:?}");
}
