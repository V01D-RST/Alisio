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

//! Waits for everything that can be waited for, as it should be and with every mistake.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alisio_abi::program::*;
use system::groups::OWN;
use system::objects::*;
use system::waits::*;
use system::{call, exit, log};

use crate::objects::{self, HERE, PAGE, RW, THERE, code, start_child, start_child_in};
use crate::team::{MS, close_all, move_to_line, sleep, soon};
use system::threads::{Own, Team};

pub fn use_them(process: Handle, space: Handle) {
    check_events();
    check_arguments(space);
    check_time();
    check_ends(process, space);
    check_words(process, space);
    check_shared_words(space);
    check_interruptions(process, space);
    check_kill(space);
    log!("self-test: whoever waits is told, and nobody else");
}

const TIMED_OUT: Result<usize, Error> = Err(Error::TIMED_OUT);

fn active(event: Handle) -> Condition {
    on(ConditionKind::ACTIVE, event)
}

fn check_events() {
    let [one, two] = [(); 2].map(|()| create_event(0).expect("there is memory"));
    let manual = create_event(MANUAL).expect("there is memory");
    let list = [one, two, manual].map(active);
    assert_eq!(wait_any(&list, NOW), TIMED_OUT);
    signal(two).expect("it is an event");
    signal(two).expect("it is an event");
    signal(manual).expect("it is an event");
    assert_eq!(wait_any(&list, NEVER), Ok(1), "it is before the other");
    assert_eq!(wait_any(&list, NEVER), Ok(2), "the other was only once");
    assert_eq!(wait_any(&list, NOW), Ok(2), "it does not go back by itself");
    assert_eq!(wait_all(&list, NOW), Err(Error::TIMED_OUT));
    signal(one).expect("it is an event");
    assert_eq!(wait_all(&list, after(MS)), Err(Error::TIMED_OUT));
    signal(two).expect("it is an event");
    assert_eq!(wait_all(&list, NEVER), Ok(()), "the first one was still active");
    assert_eq!(wait_any(&list[..2], NOW), TIMED_OUT, "but not any more");
    clear(manual).expect("it is an event");
    assert_eq!(wait_any(&list, NOW), TIMED_OUT);
    // The longest list, with the same thing many times.
    let mut long = [active(one); MAX_CONDITIONS];
    long[MAX_CONDITIONS - 1] = active(two);
    assert_eq!(wait_any(&long, after(MS)), TIMED_OUT);
    signal(two).expect("it is an event");
    assert_eq!(wait_any(&long, NEVER), Ok(MAX_CONDITIONS - 1));
    close_all([one, two, manual]);
}

fn check_arguments(space: Handle) {
    let bad_argument = Err(Error::BAD_ARGUMENT);
    let bad_address = Err(Error::BAD_ADDRESS);
    let event = create_event(0).expect("there is memory");
    signal(event).expect("it is an event");
    for options in [2, 3, 1 << 32, u64::MAX] {
        assert_eq!(create_event(options).map(drop), Err(Error::BAD_ARGUMENT));
    }
    let good = active(event);
    // SAFETY: the kernel only reads, and at most this program waits.
    let wait = |mode, list: u64, count| unsafe { call(WAIT, [mode, list, count, NOW]) }.map(drop);
    let list = [good; MAX_CONDITIONS + 1];
    let address = list.as_ptr() as u64;
    assert_eq!(wait(2, address, 1), bad_argument);
    assert_eq!(wait(ANY, address, MAX_CONDITIONS as u64 + 1), bad_argument);
    assert_eq!(wait(ANY, address, u64::MAX), bad_argument);
    assert_eq!(wait(ALL, address, 0), bad_argument, "nothing would ever end it");
    for address in [0, code() - 24, STACK_END - 23, 1 << 47, u64::MAX - 22, u64::MAX] {
        assert_eq!(wait(ANY, address, 1), bad_address, "{address:#x}");
    }
    let page = create_memory(PAGE).expect("there is memory");
    map(space, HERE, page, 0, PAGE, RW).expect("nothing uses these addresses");
    let last = HERE + PAGE - 24;
    // SAFETY: it is there, and only this uses it.
    unsafe { (last as *mut Condition).write(good) };
    assert_eq!(wait(ANY, last, 2), bad_address, "the second one is outside");
    // SAFETY: as above.
    unsafe { unmap(space, HERE, PAGE) }.expect("it is there");
    close(page).expect("it is open");

    let word = AtomicU32::new(0);
    let not_zero = not_same(&word, 0, Handle(0));
    let any = |condition| wait_any(&[condition], NOW).map(drop);
    assert_eq!(any(not_zero), Err(Error::TIMED_OUT));
    assert_eq!(wait_all(&[not_zero], NOW), bad_argument, "words are only for any");
    for kind in [0, 10, 11, 1 << 31, u32::MAX] {
        assert_eq!(any(Condition { kind: ConditionKind(kind), ..good }), bad_argument, "{kind}");
    }
    assert_eq!(any(Condition { address: 8, ..good }), bad_argument);
    assert_eq!(any(Condition { value: 1, ..good }), bad_argument);
    let shifted = |kind, by| Condition { kind, address: not_zero.address + by, ..not_zero };
    for (kind, by) in [
        (ConditionKind::NOT_SAME_2, 1),
        (ConditionKind::NOT_SAME_4, 2),
        (ConditionKind::NOT_SAME_8, not_zero.address % 8 + 4),
    ] {
        assert_eq!(any(shifted(kind, by)), bad_address);
    }
    assert_eq!(any(Condition { address: 0, ..not_zero }), bad_address);
    assert_eq!(any(Condition { address: 1 << 63, ..not_zero }), bad_address);

    // Each thing can only be waited for in what has it, and by whoever can.
    let memory = create_memory(PAGE).expect("there is memory");
    let [channel, other] = system::messages::create_channel().expect("there is memory");
    let wrong = Err(Error::WRONG_OBJECT);
    for (kind, not_for) in [
        (ConditionKind::ACTIVE, [memory, channel]),
        (ConditionKind::ENDED, [memory, event]),
        (ConditionKind::MESSAGE, [event, space]),
        (ConditionKind::ROOM, [event, space]),
        (ConditionKind::CLOSED, [event, space]),
    ] {
        not_for.iter().for_each(|handle| assert_eq!(any(on(kind, *handle)), wrong, "{kind:?}"));
        assert_eq!(any(on(kind, Handle(event.0 ^ 1))), Err(Error::BAD_HANDLE));
    }
    assert_eq!(any(not_same(&word, 0, event)), wrong, "it is not a thread");
    let weak = copy(event, first_rights::EVENT.without(Rights::WAIT)).expect("there are fewer");
    assert_eq!(any(active(weak)), Err(Error::NO_PERMISSION));
    assert_eq!(signal(weak), Ok(()));
    let weak = copy(event, first_rights::EVENT.without(Rights::SIGNAL)).expect("there are fewer");
    assert_eq!([signal(weak), clear(weak)], [Err(Error::NO_PERMISSION); 2]);
    let weak = copy(channel, first_rights::CHANNEL.without(Rights::WAIT)).expect("there are fewer");
    assert_eq!(any(on(ConditionKind::ROOM, weak)), Err(Error::NO_PERMISSION));
    // If there is anything wrong, nothing is taken.
    assert_eq!(wait_any(&[good, active(memory)], NOW).map(drop), wrong);
    assert_eq!(wait_any(&[good], NOW), Ok(0));

    assert_eq!(wake(&word, 5, 0), Ok(0));
    assert_eq!(wake(&word, 5, event.0.into()), Err(Error::WRONG_OBJECT));
    assert_eq!(wake(&word, 5, 4), Err(Error::BAD_HANDLE));
    // SAFETY: nobody waits.
    assert_eq!(unsafe { call(WAKE, [1 << 47, 1, 0]) }.map(drop), bad_address);
    let requeue = |address, size, to| {
        // SAFETY: as above.
        unsafe { call(REQUEUE, [address, 0, size, u64::MAX, to, 0]) }.map(drop)
    };
    let address = word.as_ptr() as u64;
    for size in [0, 3, 16, u64::MAX] {
        assert_eq!(requeue(address, size, address), bad_argument);
    }
    assert_eq!(requeue(address + 2, 4, address), bad_address);
    assert_eq!(requeue(address, 4, 0), bad_address);
    assert_eq!(requeue(address, 4, address), Ok(()));
    for handle in [event, memory, channel, other] {
        close(handle).expect("it is open");
    }
}

fn check_time() {
    let start = now();
    for _ in 0..1000 {
        assert!(now() >= start);
    }
    for milliseconds in [1, 5, 30] {
        let limit = after(milliseconds * MS);
        assert_eq!(wait_any(&[], limit), TIMED_OUT);
        assert!(now() >= limit, "it was too early");
    }
    let start = now();
    // A limit that has passed is the same as none.
    for limit in [NOW, 1, start] {
        assert_eq!(wait_any(&[], limit), TIMED_OUT);
    }
    assert!(now() - start < 30_000 * MS);
}

fn check_ends(process: Handle, space: Handle) {
    let ended = |handle| on(ConditionKind::ENDED, handle);
    let mut team = Team::new(process, space, 32);
    let event = create_event(0).expect("there is memory");
    VALUE.store(event.0.into(), Ordering::Relaxed);
    let thread = team.start(|_| wait_for(ConditionKind::ACTIVE, event_there(), soon()).unwrap(), 0);
    assert_eq!(wait_any(&[ended(process), ended(thread)], after(5 * MS)), TIMED_OUT);
    signal(event).expect("it is an event");
    assert_eq!(wait_any(&[ended(process), ended(thread)], soon()), Ok(1));
    assert_eq!(status(thread), Ok(Status::ENDED));
    team.join();
    for _ in 0..5 {
        let child = start_child(space, objects::EXITS, 7, None);
        assert_eq!(wait_any(&[active(event), ended(child)], soon()), Ok(1));
        assert_eq!(status(child), Ok(Status::exited(7)));
        assert_eq!(wait_any(&[ended(child)], NOW), Ok(0), "it stays like that");
        close(child).expect("it is open");
    }
    close(event).expect("it is open");
}

/// Something for the threads of these tests.
static VALUE: AtomicU64 = AtomicU64::new(0);
static WORDS: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

fn event_there() -> Handle {
    Handle(VALUE.load(Ordering::Relaxed) as u32)
}

fn check_words(process: Handle, space: Handle) {
    // Only the bytes that it says count.
    let word = AtomicU64::new(0x8877_6655_4433_2211);
    let address = word.as_ptr() as u64;
    for (kind, by, value) in [
        (ConditionKind::NOT_SAME_1, 0, 0x11),
        (ConditionKind::NOT_SAME_1, 7, 0x88),
        (ConditionKind::NOT_SAME_2, 2, 0x4433),
        (ConditionKind::NOT_SAME_4, 4, 0x8877_6655),
        (ConditionKind::NOT_SAME_8, 0, 0x8877_6655_4433_2211),
    ] {
        let condition = |value| Condition { kind, handle: Handle(0), address: address + by, value };
        assert_eq!(wait_any(&[condition(value)], NOW), TIMED_OUT);
        for other in [value ^ 1, value << 1, 0] {
            assert_eq!(wait_any(&[condition(value), condition(other)], NEVER), Ok(1), "{other:#x}");
        }
    }

    let mut team = Team::new(process, space, 32);
    let [from, to, woken, first] = &WORDS;
    let waiter = |Own { number, .. }: Own| {
        wait_any(&[not_same(&WORDS[3], 0, Handle(0))], soon()).expect("somebody wakes it up");
        WORDS[2].fetch_add(number as u32, Ordering::Relaxed);
    };
    for number in [1, 10, 100, 1000] {
        team.start(waiter, number);
        move_to_line(first, from);
    }
    assert_eq!(requeue(from, 1, to, [1, 1], 0), Err(Error::CHANGED));
    assert_eq!(wake(to, 9, 0), Ok(0));
    assert_eq!(requeue(from, 0, to, [1, 2], 0), Ok([1, 2]));
    assert_eq!(wake(from, 9, 0), Ok(1));
    let wait_until = |value| {
        let limit = soon();
        while woken.load(Ordering::Relaxed) != value {
            assert!(now() < limit, "{} instead of {value}", woken.load(Ordering::Relaxed));
            sleep(MS);
        }
    };
    wait_until(1001);
    assert_eq!(wake(to, 1, 0), Ok(1));
    wait_until(1011);
    assert_eq!(wake(to, u64::MAX, 0), Ok(1));
    team.join();
    assert_eq!(woken.load(Ordering::Relaxed), 1111);
}

/// Another program sees the same memory somewhere else.
fn check_shared_words(space: Handle) {
    let memory = create_memory(2 * PAGE).expect("there is memory");
    map(space, THERE, memory, 0, 2 * PAGE, RW).expect("nothing uses these addresses");
    let child = create_space().expect("there is memory");
    // Only to read: it does not need more to wait.
    map(child, HERE, memory, PAGE, PAGE, Rights::READ).expect("the space is empty");
    let child = start_child_in(OWN, child, space, objects::WAITS_FOR_WORD, 0, None);
    // SAFETY: it is there until the end of this function, and the other one only reads it.
    let [other, word] = unsafe { [&*(THERE as *const AtomicU32), &*((THERE + PAGE) as *const AtomicU32)] };
    let limit = soon();
    while wake(word, 1, 0).expect("it is a word") == 0 {
        assert!(now() < limit, "it does not wait");
        sleep(MS);
    }
    // It has seen that nothing had changed, and it waits again.
    assert_eq!(wait_any(&[on(ConditionKind::ENDED, child)], after(5 * MS)), TIMED_OUT);
    word.store(33, Ordering::Release);
    wake(other, 1, 0).expect("it is a word");
    // SAFETY: this program does not use it again until it is there. The word is the same one.
    unsafe { unmap(space, THERE, 2 * PAGE) }.expect("it is there");
    map(space, THERE, memory, PAGE, PAGE, RW).expect("it is not there any more");
    // SAFETY: as above.
    let word = unsafe { &*(THERE as *const AtomicU32) };
    wake(word, 1, 0).expect("it is a word");
    wait_for(ConditionKind::ENDED, child, soon()).expect("it has seen the change");
    assert_eq!(status(child), Ok(Status::exited(33)));
    // SAFETY: nothing is using it.
    unsafe { unmap(space, THERE, PAGE) }.expect("it is there");
    close_all([memory, child]);
}

/// Ends with what somebody writes in a word.
pub fn wait_for_word() -> ! {
    // SAFETY: whoever starts this has put it there, and this only reads it.
    let word = unsafe { &*(HERE as *const AtomicU32) };
    loop {
        match word.load(Ordering::Acquire) {
            0 => wait_any(&[not_same(word, 0, Handle(0))], soon()).expect("somebody writes it"),
            value => exit(value),
        };
    }
}

fn check_interruptions(process: Handle, space: Handle) {
    WORDS.iter().for_each(|word| word.store(0, Ordering::Relaxed));
    let mut team = Team::new(process, space, 32);
    let waiter = |_: Own| {
        assert_eq!(wait_any(&[not_same(&WORDS[0], 0, Handle(0))], soon()), Err(Error::INTERRUPTED));
        WORDS[1].store(1, Ordering::Release);
        while WORDS[1].load(Ordering::Acquire) == 1 {
            core::hint::spin_loop();
        }
        // It came while it was not waiting. There were two, and they count once.
        let event = create_event(MANUAL).expect("there is memory");
        signal(event).expect("it is an event");
        assert_eq!(wait_any(&[active(event)], NOW), Err(Error::INTERRUPTED));
        assert_eq!(wait_any(&[active(event)], NOW), Ok(0));
        close(event).expect("it is open");
    };
    let thread = team.start(waiter, 0);
    let weak = copy(thread, first_rights::THREAD.without(Rights::CONTROL)).expect("there are fewer");
    assert_eq!(interrupt(weak), Err(Error::NO_PERMISSION));
    // Nor lend anything to it.
    let weaker = copy(thread, Rights::NONE).expect("there are fewer");
    let denied = Err(Error::NO_PERMISSION);
    assert_eq!(wait_any(&[not_same(&WORDS[2], 0, weaker)], NOW), denied);
    assert_eq!(wait_any(&[not_same(&WORDS[2], 0, weak)], NOW), TIMED_OUT);
    assert_eq!(wake(&WORDS[2], 1, weaker.0.into()).map(drop), denied.map(drop));
    interrupt(thread).expect("it is a thread");
    while WORDS[1].load(Ordering::Acquire) == 0 {
        core::hint::spin_loop();
    }
    interrupt(thread).expect("it is a thread");
    interrupt(thread).expect("it is a thread");
    WORDS[1].store(2, Ordering::Release);
    team.join();
    close_all([weak, weaker]);
}

/// Programs end even if their threads wait for something that never comes.
fn check_kill(space: Handle) {
    for what in [objects::WAITS_FOR_NOTHING, objects::WAITS_FOR_ANSWER] {
        let children = [(); 3].map(|()| start_child(space, what, 0, None));
        sleep(5 * MS);
        for child in children {
            assert_eq!(kill(child), Ok(()));
            wait_for(ConditionKind::ENDED, child, soon()).expect("it was told to end");
            assert_eq!(status(child), Ok(Status::KILLED));
            close(child).expect("it is open");
        }
    }
}
