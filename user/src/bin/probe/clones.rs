//! Copies of a space: what each one sees of the others.

use core::hint::spin_loop;
use core::sync::atomic::{AtomicU32, Ordering};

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
/// each page, from 1.
const SHARED: u64 = 0x1000_0000;
const PRIVATE: u64 = 0x1040_0000 - PAGE;
const ABSENT: u64 = 0x1080_0000;
const EMPTY: u64 = 0x10c0_0000;
const CONSTANT: u64 = 0x1100_0000;
const SIZE: u64 = 3 * PAGE;

pub fn make_them(process: Handle, own_space: Handle) {
    let data = create_memory(PAGE).expect("there is memory");
    let space = create_program(own_space, data);
    let memory = create_memory(SIZE).expect("there is memory");
    map(own_space, WINDOW, memory, 0, SIZE, RW).expect("nothing uses these addresses");
    (0..3).for_each(|page| write(WINDOW + page * PAGE, page + 1));
    check_mistakes(space, memory);

    let private = copy(memory, Rights::READ).expect("it has it");
    map(space, SHARED, memory, 0, SIZE, RW).expect("nothing uses these addresses");
    map_as(COPIED, space, PRIVATE, private, 0, SIZE, RW).expect("it does not need to write there");
    map_as(OMITTED, space, ABSENT, memory, 0, SIZE, RW).expect("nothing uses these addresses");
    map_as(ZEROED, space, EMPTY, memory, 0, SIZE, RW).expect("nothing uses these addresses");
    map_as(COPIED, space, CONSTANT, private, PAGE, PAGE, Rights::READ).expect("nothing uses it");
    close(private).expect("it is open");

    let mut first = Machine::new(space);
    each_kind(&mut first);
    the_kernel_writes(&mut first);
    generations(&mut first);
    let mut team = Team::new(process, own_space, 8);
    words(&mut team, &mut first);
    copies_while_it_runs(&mut team, &mut first);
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
    // One writes, then the other, and in the last page, nobody.
    second.store(SHARED, 10);
    assert_eq!([first.load(SHARED), read(WINDOW)], [10, 10]);
    second.store(PRIVATE, 20);
    assert_eq!([second.load(PRIVATE), read(PRIVATE)], [20, 20]);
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
