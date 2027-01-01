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

//! Copies of a space: what each one sees of the others.

use core::hint::spin_loop;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use alisio_abi::program::*;
use system::messages::{create_channel, receive, send};
use system::objects::*;
use system::threads::{Own, Team};
use system::waits::*;
use system::{call, log};

use crate::guests::{DATA, Machine, PAGE_FAULT, WINDOW, create_program, read, write};
use crate::objects::{PAGE, RW};
use crate::team::{MS, sleep, soon};

/// Things of three pages each, in different page tables. All the memory starts with the number of
/// each page, from 1, at the beginning and at the end of it.
const SHARED: u64 = 0x1000_0000;
const PRIVATE: u64 = 0x1040_0000 - PAGE;
const ABSENT: u64 = 0x1080_0000;
const EMPTY: u64 = 0x10c0_0000;
const CONSTANT: u64 = 0x1100_0000;
/// Only the last page of the shared memory.
const TAIL: u64 = 0x1140_0000;
const SIZE: u64 = 3 * PAGE;
/// The last word of a page.
const LAST: u64 = PAGE - 8;

pub fn make_them(process: Handle, own_space: Handle) {
    let data = create_memory(PAGE).expect("there is memory");
    let space = create_program(own_space, data);
    let memory = create_memory(SIZE).expect("there is memory");
    map(own_space, WINDOW, memory, 0, SIZE, RW).expect("nothing uses these addresses");
    for page in 0..3 {
        write(WINDOW + page * PAGE, page + 1);
        write(WINDOW + page * PAGE + LAST, page + 1);
    }
    check_mistakes(space, memory);

    let private = copy(memory, Rights::READ).expect("it has it");
    map(space, SHARED, memory, 0, SIZE, RW).expect("nothing uses these addresses");
    map_as(COPIED, space, PRIVATE, private, 0, SIZE, RW).expect("it does not need to write there");
    map_as(OMITTED, space, ABSENT, memory, 0, SIZE, RW).expect("nothing uses these addresses");
    map_as(ZEROED, space, EMPTY, memory, 0, SIZE, RW).expect("nothing uses these addresses");
    map_as(COPIED, space, CONSTANT, private, PAGE, PAGE, Rights::READ).expect("nothing uses it");
    map(space, TAIL, memory, 2 * PAGE, PAGE, RW).expect("nothing uses these addresses");
    close(private).expect("it is open");

    let mut first = Machine::new(space);
    each_kind(&mut first);
    the_kernel_writes(&mut first);
    generations(&mut first);
    let mut team = Team::new(process, own_space, 8);
    words(&mut team, &mut first);
    copies_while_it_runs(&mut team, &mut first);
    threads_without_calls(&mut team, &first);
    log!("self-test: each copy only had what it should");
}

fn check_mistakes(space: Handle, memory: Handle) {
    assert_eq!(clone_space(Handle(1 << 20 | 1)), Err(Error::BAD_HANDLE));
    assert_eq!(clone_space(memory), Err(Error::WRONG_OBJECT));
    let weak = copy(space, Rights::SEND.and(Rights::COPY)).expect("it has them");
    assert_eq!(clone_space(weak), Err(Error::NO_PERMISSION));
    close(weak).expect("it is open");
    for access in [4 << 8 | 1, COPIED, COPIED | 7, OMITTED | 2, 1 << 32 | 1] {
        // SAFETY: at most, it puts something in a space that nobody uses.
        let result = unsafe { call(MAP, [space.0.into(), PRIVATE, memory.0.into(), 0, PAGE, access]) };
        assert_eq!(result, Err(Error::BAD_ARGUMENT), "{access:#x}");
    }
    // Something empty is also something.
    let empty = create_space().expect("there is memory");
    close(clone_space(empty).expect("there is memory")).expect("it is open");
    close(empty).expect("it is open");
}

fn clone_of(machine: &Machine) -> Machine {
    Machine::new(clone_space(machine.space).expect("there is memory"))
}

fn each_kind(first: &mut Machine) {
    let mut second = clone_of(first);
    for page in 0..3 {
        let place = page * PAGE;
        assert_eq!(second.load(SHARED + place), page + 1);
        assert_eq!(second.load(PRIVATE + place), page + 1);
        assert_eq!(second.fail_to_load(ABSENT + place), (PAGE_FAULT, 4, ABSENT + place));
        assert_eq!(second.load(EMPTY + place), 0);
    }
    assert_eq!(second.load(TAIL), 3);
    // One writes, then the other, and in the last page, nobody.
    second.store(SHARED, 10);
    assert_eq!([first.load(SHARED), read(WINDOW)], [10, 10]);
    second.store(PRIVATE, 20);
    assert_eq!([second.load(PRIVATE), read(PRIVATE), read(PRIVATE + LAST)], [20, 20, 1]);
    // Nobody had written there: it still was the same memory.
    assert_eq!(first.load(PRIVATE), 10);
    first.store(PRIVATE + PAGE, 30);
    assert_eq!([read(PRIVATE + PAGE), read(WINDOW + PAGE)], [30, 2]);
    assert_eq!(second.load(PRIVATE + PAGE), 2);
    second.store(EMPTY, 40);
    assert_eq!([first.load(EMPTY), first.load(ABSENT)], [10, 10]);
    // This program is also one that writes: the page is not there for writing yet.
    assert_eq!(second.load(PRIVATE + 2 * PAGE), 3);
    write(PRIVATE + 2 * PAGE + 8, 50);
    assert_eq!([read(PRIVATE + 2 * PAGE), read(PRIVATE + 2 * PAGE + 8)], [3, 50]);
    assert_eq!([first.load(PRIVATE + 2 * PAGE + 8), read(WINDOW + 2 * PAGE + 8)], [0, 0]);
    // A copy does not allow more than there was.
    for machine in [&mut *first, &mut second] {
        assert_eq!(machine.load(CONSTANT), 2);
        assert_eq!(machine.fail_to_store(CONSTANT), (PAGE_FAULT, 4 | 2 | 1, CONSTANT));
    }
    // What was only of the second one goes with it, and what was of both stays.
    assert_eq!(first.load(PRIVATE), 10);
    close(second.space).expect("it is open");
    first.store(PRIVATE, 60);
    assert_eq!([first.load(PRIVATE), read(WINDOW), first.load(PRIVATE + 2 * PAGE)], [60, 10, 3]);
}

/// What the kernel does for a program is as if the program did it.
fn the_kernel_writes(first: &mut Machine) {
    let [one, other] = create_channel().expect("there is memory");
    let mut letter = Letter::EMPTY;
    // Longer than a page, so it goes in two.
    let bytes = [7; Letter::MAX_LEN];
    letter.write(&bytes, &[]);
    let place = PRIVATE + 16;
    let mut second = clone_of(first);
    let before = first.load(PRIVATE + PAGE);
    send(one, &letter).expect("there is room");
    second.load(PRIVATE);
    // SAFETY: there is room for it, and the numbers of a letter can be any.
    let there = unsafe { &mut *(place as *mut Letter) };
    receive(other, there, NOW).expect("it is there");
    assert_eq!(there.bytes(), bytes);
    // What it reads is also from there.
    send(one, there).expect("there is room");
    receive(other, &mut letter, NOW).expect("it is there");
    assert_eq!(letter.bytes(), bytes);
    assert_ne!(second.load(PRIVATE + PAGE), before);
    assert_eq!([first.load(PRIVATE + PAGE), read(place)], [before, 0]);
    [one, other, second.space].into_iter().for_each(|handle| close(handle).expect("it is open"));
}

/// Copies of copies.
fn generations(first: &mut Machine) {
    const COUNT: u64 = 12;
    let (own, common) = (PRIVATE + PAGE, PRIVATE + 2 * PAGE);
    first.store(own, 100);
    first.store(common, 200);
    let mut last = clone_of(first);
    let mut all = [const { None }; COUNT as usize];
    for number in 0..COUNT {
        last.store(own, number);
        last.store(own + 8 * (1 + number), number);
        all[number as usize] = Some(last);
        last = clone_of(all[number as usize].as_ref().expect("it was just there"));
    }
    close(last.space).expect("it is open");
    // They go in any order, and those that stay do not notice.
    for step in 0..COUNT {
        for (number, machine) in (0..).zip(&mut all) {
            let Some(machine) = machine else { continue };
            assert_eq!([machine.load(own), machine.load(common)], [number, 200]);
            for older in 0..COUNT {
                let expected = if older <= number { older } else { 0 };
                assert_eq!(machine.load(own + 8 * (1 + older)), expected);
            }
        }
        let leaves = all[(step * 5 % COUNT) as usize].take().expect("each one goes once");
        close(leaves.space).expect("it is open");
        // The last one to write in something can be the only one left.
        if let Some(machine) = &mut all[((step * 5 + 1) % COUNT) as usize] {
            machine.store(common, 201);
            machine.store(common, 200);
        }
    }
    assert_eq!([first.load(own), first.load(common)], [100, 200]);
}

/// What the threads of these tests share.
static READY: AtomicU32 = AtomicU32::new(0);

fn word_at(address: u64) -> &'static AtomicU32 {
    // SAFETY: whoever calls this knows that it is there, and only uses it like this.
    unsafe { AtomicU32::from_ptr(address as *mut u32) }
}

/// Whoever waits for a word waits for that of its space, wherever the page goes.
fn words(team: &mut Team, first: &mut Machine) {
    fn wait_there(own: Own) {
        let mut machine = Machine::new(Handle(own.number as u32));
        let place = PRIVATE + PAGE + 64;
        assert_eq!(machine.load(place), 1);
        READY.store(1, Ordering::Release);
        while word_at(place).load(Ordering::Acquire) == 1 {
            wait_any(&[not_same(word_at(place), 1, Handle(0))], soon()).expect("it is told");
        }
        assert_eq!(machine.load(place), 2);
    }
    let place = PRIVATE + PAGE + 64;
    let mut woken = 0;
    for round in 0..4 {
        READY.store(0, Ordering::Relaxed);
        first.store(place, 1);
        let before = clone_of(first);
        team.start(wait_there, first.space.0.into());
        while READY.load(Ordering::Acquire) == 0 {
            spin_loop();
        }
        sleep(5 * MS);
        let mut after = clone_of(first);
        // For the others it is another word.
        after.store(place, 3);
        assert_eq!(wake(word_at(place), u64::MAX, 0), Ok(0));
        if round % 2 == 0 {
            close(before.space).expect("it is open");
        }
        first.store(place, 2);
        // If this did not find it, it would only notice when its time is over.
        woken += wake(word_at(place), u64::MAX, 0).expect("it is there");
        team.join();
        if round % 2 != 0 {
            close(before.space).expect("it is open");
        }
        close(after.space).expect("it is open");
    }
    assert!(woken > 0, "it was never waiting");
    // What is shared is the same word for all.
    let mut second = clone_of(first);
    first.store(SHARED + 64, 1);
    READY.store(0, Ordering::Relaxed);
    let wait_for_shared = |own: Own| {
        let mut machine = Machine::new(Handle(own.number as u32));
        assert_eq!(machine.load(SHARED + 64), 1);
        READY.store(1, Ordering::Release);
        while word_at(SHARED + 64).load(Ordering::Acquire) == 1 {
            wait_any(&[not_same(word_at(SHARED + 64), 1, Handle(0))], soon()).expect("it is told");
        }
    };
    team.start(wait_for_shared, first.space.0.into());
    while READY.load(Ordering::Acquire) == 0 {
        spin_loop();
    }
    second.store(SHARED + 64, 2);
    wake(word_at(SHARED + 64), u64::MAX, 0).expect("it is there");
    team.join();
    close(second.space).expect("it is open");
}

/// Its threads go on writing, and nothing of what they write is lost, nor gets into the copies later.
fn copies_while_it_runs(team: &mut Team, first: &mut Machine) {
    const THREADS: usize = 4;
    const COPIES: usize = 40;
    /// Each thread adds this many at once, as many times as it says here at the end.
    const TIMES: u64 = 100;
    static ROUNDS: [AtomicU32; THREADS] = [const { AtomicU32::new(0) }; THREADS];
    /// Two in each page.
    fn place(number: usize) -> u64 {
        PRIVATE + number as u64 / 2 * PAGE + 1024 + number as u64 * 8
    }
    fn add(own: Own) {
        let (number, space) = ((own.number & 0xff) as usize, own.number >> 8);
        let mut machine = Machine::new(Handle(space as u32));
        while READY.load(Ordering::Acquire) == 0 {
            machine.add(place(number), TIMES);
            // This program also writes there.
            word_at(place(number) + 32).fetch_add(1, Ordering::Relaxed);
            ROUNDS[number].fetch_add(1, Ordering::Relaxed);
        }
    }
    let read_all = |machine: &mut Machine, offset: u64| {
        // From here on, this thread sees them.
        machine.load(DATA);
        [0, 1, 2, 3].map(|number| read(place(number) + offset))
    };
    READY.store(0, Ordering::Relaxed);
    let before = read_all(first, 0);
    let marks = read_all(first, 32);
    for number in 0..THREADS as u64 {
        team.start(add, u64::from(first.space.0) << 8 | number);
    }
    let mut last = before;
    let mut previous: Option<(Machine, [u64; THREADS])> = None;
    let have_all_run = || ROUNDS.iter().all(|rounds| rounds.load(Ordering::Relaxed) > 1);
    for copy in (0..).take_while(|copy| *copy < COPIES || !have_all_run()) {
        let mut new = clone_of(first);
        let values = read_all(&mut new, 0);
        assert!(values.iter().zip(last).all(|(new, last)| *new >= last), "{values:?} after {last:?}");
        // The copy is another program, which also writes.
        new.store(place(copy % THREADS) + 16, copy as u64);
        if let Some((mut old, expected)) = previous.replace((new, values)) {
            assert_eq!(read_all(&mut old, 0), expected, "it is not of its own");
            close(old.space).expect("it is open");
        }
        last = values;
    }
    READY.store(1, Ordering::Release);
    team.join();
    let rounds = [0, 1, 2, 3].map(|number| u64::from(ROUNDS[number].load(Ordering::Relaxed)));
    let after = |before: [u64; THREADS], times| [0, 1, 2, 3].map(|n| before[n] + rounds[n] * times);
    assert_eq!(read_all(first, 0), after(before, TIMES));
    assert_eq!(read_all(first, 32), after(marks, 1));
    let (last, _) = previous.expect("there were some");
    close(last.space).expect("it is open");
}

/// The kernel cannot count on threads that call it, or on the pages that a CPU remembers going away by
/// themselves. Two threads count in the same pages, another one looks, and this one makes copies.
fn threads_without_calls(team: &mut Team, first: &Machine) {
    const PLACE: u64 = 0x1180_0000;
    const PAGES: usize = 16;
    const COPIES: u32 = 60;
    /// No counter gets there.
    const OTHER: u32 = 1 << 31;
    /// How far each counter is, for sure. This is not in the copies.
    static PROGRESS: [[AtomicU32; PAGES]; 2] = [const { [const { AtomicU32::new(0) }; PAGES] }; 2];
    static IS_OVER: AtomicBool = AtomicBool::new(false);
    /// Whether the second one goes on.
    static ARE_BOTH: AtomicBool = AtomicBool::new(true);

    fn counter(number: usize, page: usize) -> &'static AtomicU32 {
        word_at(PLACE + page as u64 * PAGE + 8 * number as u64)
    }
    fn look_at(own: &Own) -> (Machine, usize) {
        let mut machine = Machine::new(Handle((own.number >> 8) as u32));
        machine.load(DATA);
        (machine, (own.number & 0xff) as usize)
    }
    fn count(own: Own) {
        let (mut machine, number) = look_at(&own);
        for round in 0.. {
            for (page, progress) in PROGRESS[number].iter().enumerate() {
                let before = counter(number, page).fetch_add(1, Ordering::AcqRel);
                assert_eq!(before, round, "something was lost in page {page}");
                progress.store(round + 1, Ordering::Release);
            }
            if IS_OVER.load(Ordering::Relaxed) {
                return;
            }
            if number == 1 {
                // The CPU forgets the pages. The other one does not.
                machine.load(DATA);
                while !ARE_BOTH.load(Ordering::Relaxed) && !IS_OVER.load(Ordering::Relaxed) {
                    spin_loop();
                }
            }
        }
    }
    fn look(own: Own) {
        let _machine = look_at(&own);
        while !IS_OVER.load(Ordering::Relaxed) {
            for (number, page) in (0..2 * PAGES).map(|i| (i % 2, i / 2)) {
                let progress = PROGRESS[number][page].load(Ordering::Acquire);
                let now = counter(number, page).load(Ordering::Acquire);
                assert!((progress..OTHER).contains(&now), "{now:#x} after {progress:#x} in page {page}");
            }
        }
    }

    let memory = create_memory(PAGES as u64 * PAGE).expect("there is memory");
    map_as(COPIED, first.space, PLACE, memory, 0, PAGES as u64 * PAGE, RW).expect("nothing uses it");
    close(memory).expect("it is open");
    let space = u64::from(first.space.0) << 8;
    team.start(count, space);
    team.start(count, space | 1);
    team.start(look, space);
    let read_all =
        || core::array::from_fn::<_, { 2 * PAGES }, _>(|i| counter(i % 2, i / 2).load(Ordering::Relaxed));
    let mut previous = None;
    for copy in 0..COPIES {
        let is_only_one = copy % 2 == 0;
        ARE_BOTH.store(!is_only_one, Ordering::Relaxed);
        let mut new = clone_of(first);
        // From here on, this thread sees the copy.
        new.load(DATA);
        if is_only_one {
            let before = read_all();
            let start = now();
            while now() < start + MS / 50 {}
            assert_eq!(read_all(), before, "somebody still writes in the copy");
        } else {
            // While the others get their own pages. Nobody may see this there. They come from the other
            // end, so in some page this is just after them.
            (0..2 * PAGES).rev().for_each(|i| counter(i % 2, i / 2).store(OTHER, Ordering::Relaxed));
        }
        if let Some(space) = previous.replace(new.space) {
            close(space).expect("it is open");
        }
    }
    IS_OVER.store(true, Ordering::Relaxed);
    team.join();
    close(previous.expect("there were some")).expect("it is open");
    Machine::new(first.space).load(DATA);
    let expected = |i: usize| PROGRESS[i % 2][i / 2].load(Ordering::Relaxed);
    assert_eq!(read_all(), core::array::from_fn(expected));
}
