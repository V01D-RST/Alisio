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

//! Programs that fail in every way while others talk to them, and what those notice.

use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alisio_abi::archive::{self, ArchiveError};
use alisio_abi::probe::*;
use alisio_abi::program::*;
use alisio_elf::ElfError;
use alisio_elf::image::ImageError;
use system::birth::{First, Given, Own as OwnObjects, receive_own};
use system::groups;
use system::messages::*;
use system::names::Name;
use system::objects::*;
use system::programs::{Child, Limits, StartError, Starter};
use system::waits::*;
use system::{exit, log};

use crate::objects::{HERE, PAGE, RW};
use crate::random::Random;
use crate::team::{MS, Mutex, soon};
use system::threads::{Own, Team};

/// Answers a few questions and fails. The detail chooses how, and the rest of what it does.
pub const FAILS: u64 = CHILDREN + 11;

/// Enough for all of these.
const LIMITS: Limits = Limits { memory: 4 << 20, threads: 40 };

pub const ARCHIVE: u64 = 0x1_0000_0000;
pub const PLACE: u64 = 0x2_0000_0000;

pub fn start_them(seed: u64, first: First) {
    let starter = Starter::new(&first.own, ARCHIVE, PLACE).expect("the kernel gives it");
    let (memory, _) = first.own.archive.expect("it is there");
    for right in [Rights::WRITE, Rights::EXECUTE] {
        assert_eq!(copy(memory, right), Err(Error::NO_PERMISSION), "it is only to read");
    }
    if seed == 0 {
        // They end with this one, because nobody else has their groups.
        for _ in 0..3 {
            let child = starter.start("adder", 0, LIMITS, Given::default());
            core::mem::forget(child.expect("it is right"));
        }
        return;
    }
    check_what_cannot_start(starter);
    check_groups(starter);
    replace_those_that_fail(seed, first.own, starter);
}

/// How many handles this program has open, if the first places of the table are always the first
/// to be used. For that, this leaves the free ones in the same order: the last one that is closed is
/// the next one to be opened.
pub fn open_handles() -> usize {
    const FIRST: u32 = 128;
    let others = [(); 2 * FIRST as usize].map(|()| create_event(0).expect("there is memory"));
    let is_one_of_the_first = |handle: &&Handle| handle.0 >> 1 & 0xffff < FIRST;
    let free = others.iter().filter(is_one_of_the_first).count();
    others.into_iter().rev().for_each(|handle| close(handle).expect("it is open"));
    FIRST as usize - free
}

fn check_what_cannot_start(starter: Starter) {
    let Starter { space, archive: all, .. } = starter;
    let before = open_handles();
    let start = |archive: &[u8], name| {
        // What it would get is closed too.
        let mut given = Given::default();
        given.add(Name::new("event"), Owned::new(create_event(0).expect("there is memory")));
        Starter { archive, ..starter }.start(name, 0, LIMITS, given).map(drop)
    };
    assert_eq!(start(all, "nobody"), Err(StartError::Archive(ArchiveError::Missing)));
    assert_eq!(start(&all[..100], "adder"), Err(StartError::Archive(ArchiveError::Damaged)));

    // A copy, to break it.
    let file = archive::find(all, "adder").expect("it is there");
    let head = archive::header("adder", file.len());
    let start_of_file = archive::MAGIC.len() + head.len();
    let len = start_of_file + file.len();
    let size = (len as u64).next_multiple_of(PAGE);
    let memory = Owned::new(create_memory(size).expect("there is memory"));
    map(space, HERE, memory.get(), 0, size, RW).expect("nothing uses these addresses");
    // SAFETY: that much has just been put there, and only this uses it until it is removed.
    let copy = unsafe { core::slice::from_raw_parts_mut(HERE as *mut u8, len) };
    let restore = |copy: &mut [u8]| {
        copy[..archive::MAGIC.len()].copy_from_slice(&archive::MAGIC);
        copy[archive::MAGIC.len()..start_of_file].copy_from_slice(&head);
        copy[start_of_file..].copy_from_slice(file);
    };
    restore(copy);
    assert_eq!(start(copy, "adder"), Ok(()));
    copy[start_of_file] ^= 1;
    assert_eq!(start(copy, "adder"), Err(StartError::Corrupt(ElfError::BadMagic)));
    // Each segment has 56 bytes, after a header of 64: its rights are at 4, and its size at 40.
    let segment = |index: usize| start_of_file + 64 + index * 56;
    let size_at = |index: usize| segment(index) + 40..segment(index) + 48;
    restore(copy);
    copy[segment(0) + 4] = 7;
    assert_eq!(start(copy, "adder"), Err(StartError::Refused(ImageError::WritableCode)));
    restore(copy);
    // The first one is right, so there is something to leave behind.
    let last = (0..3).rev().find(|index| copy[size_at(*index)] != [0; 8]).expect("it has some");
    assert_ne!(last, 0);
    copy[size_at(last)].copy_from_slice(&(1u64 << 38).to_le_bytes());
    for _ in 0..100 {
        assert_eq!(start(copy, "adder"), Err(StartError::Kernel(Error::OUT_OF_MEMORY)));
        let occupied = Starter { place: ARCHIVE, ..starter }.start("adder", 0, LIMITS, Given::default());
        let occupied = occupied.map(drop);
        assert_eq!(occupied, Err(StartError::Kernel(Error::BAD_ADDRESS)));
    }
    // SAFETY: nothing uses it any more.
    unsafe { unmap(space, HERE, size) }.expect("it is there");
    drop(memory);
    for (limits, error) in [
        (Limits { memory: PAGE, ..LIMITS }, Error::OUT_OF_MEMORY),
        (Limits { memory: 40 * PAGE, ..LIMITS }, Error::OUT_OF_MEMORY),
        (Limits { threads: 0, ..LIMITS }, Error::FULL),
    ] {
        let result = starter.start("adder", 0, limits, Given::default()).map(drop);
        assert_eq!(result, Err(StartError::Kernel(error)));
    }
    assert_eq!(start(all, "adder"), Ok(()), "there is nothing in the way");
    assert_eq!(open_handles(), before);
}

/// What each program uses counts for its group, and it ends when nobody has it any more.
fn check_groups(starter: Starter) {
    let what = FAILS | (GOES_ON as u64) << DETAIL_SHIFT;
    let child = starter.start("probe", what, LIMITS, Given::default()).expect("there is memory");
    let Child { group, process, channel } = child;
    assert_eq!(groups::limit(group.get(), MEMORY), Ok(LIMITS.memory));
    assert_eq!(groups::limit(group.get(), THREADS), Ok(LIMITS.threads));
    let used = groups::used(group.get(), MEMORY).expect("it is open");
    assert!((20 * PAGE..LIMITS.memory).contains(&used), "it has {used} bytes");
    assert_ne!(groups::used(group.get(), THREADS), Ok(0));
    drop(group);
    wait_for(ConditionKind::ENDED, process.get(), soon()).expect("it ends soon");
    assert_eq!(status(process.get()), Ok(Status::KILLED));
    wait_for(ConditionKind::CLOSED, channel.get(), soon()).expect("it has let go of everything");
}

/// Runs code that the CPU does not let programs run.
macro_rules! forbidden {
    ($($code:tt)*) => {
        // SAFETY: not safe by design, the program ends there and only it.
        |_, _| unsafe { asm!($($code)*, options(noreturn)) }
    };
}

/// How a program ends: what others see, and what does it.
type Way = (Status, fn(OwnObjects, &mut Team));

const PAGE_FAULT: u8 = 14;

/// It never changes.
static WAYS: [Way; 13] = [
    (Status::failed(PAGE_FAULT), forbidden!("mov byte ptr [0], 1", "ud2")),
    (Status::failed(PAGE_FAULT), forbidden!("2:", "push rax", "jmp 2b")),
    (Status::failed(6), |_, _| fail()),
    (Status::failed(13), forbidden!("hlt", "ud2")),
    (Status::failed(0), forbidden!("xor ecx, ecx", "div ecx", "ud2")),
    (Status::exited(7), |_, _| exit(7)),
    (Status::exited(101), |_, _| panic!("on purpose")),
    (Status::exited(0), |_, _| exit_thread()),
    (Status::KILLED, |own, _| kill(own.process).expect("it can")),
    // Another thread fails while this one waits.
    (Status::failed(6), |_, team| {
        team.start(|_| fail(), 0);
        _ = wait_any(&[], NEVER);
    }),
    // It goes on until somebody ends it.
    (Status::KILLED, |_, _| {
        loop {
            answer_one();
        }
    }),
    // Each part of the program only allows what it needs.
    (Status::failed(PAGE_FAULT), forbidden!("mov byte ptr [rip + {}], 1", "ud2", sym answer_one)),
    (Status::failed(PAGE_FAULT), forbidden!("mov byte ptr [rip + {}], 1", "ud2", sym WAYS)),
];

fn fail() {
    // SAFETY: as above.
    unsafe { asm!("ud2", options(noreturn)) }
}

const LEAVES: usize = 7;
const GOES_ON: usize = 10;

/// What a program that fails gets its questions from.
static SERVER: AtomicU32 = AtomicU32::new(0);

/// Gives what is needed to answer, with the letter.
fn take_one(letter: &mut Letter) -> Handle {
    let reply = receive(Handle(SERVER.load(Ordering::Relaxed)), letter, soon());
    reply.expect("others ask until this ends").expect("they are calls")
}

static NUMBER: AtomicU64 = AtomicU64::new(0);

fn answer_one() {
    let mut letter = Letter::EMPTY;
    let reply = take_one(&mut letter);
    let question = u64::from_le_bytes(letter.bytes().try_into().expect("it is a number"));
    let same = letter.handles;
    letter.write(&(question ^ NUMBER.load(Ordering::Relaxed)).to_le_bytes(), &same[..letter.count as usize]);
    answer(reply, &letter).expect("whoever asks waits");
}

pub fn answer_some_and_fail(number: u64, channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    SERVER.store(channel.0, Ordering::Relaxed);
    NUMBER.store(number, Ordering::Relaxed);
    let mut random = Random(number);
    let way = number as usize % WAYS.len();
    let mut team = Team::new(own.process, own.space, 32);
    // Unless it only ends with its last thread.
    let helpers = if way == LEAVES { 0 } else { random.below(3) };
    for _ in 0..helpers {
        team.start(
            |_| loop {
                answer_one()
            },
            0,
        );
    }
    (0..random.below(30)).for_each(|_| answer_one());
    if random.below(2) == 0 {
        // Somebody waits for this one, and it has something of theirs.
        take_one(&mut Letter::EMPTY.clone());
    }
    WAYS[way].1(own, &mut team);
    loop {
        core::hint::spin_loop();
    }
}

const SERVERS: usize = 3;

static MUTEX: Mutex = Mutex::new();
/// With the mutex: the channel to each program, and its number. All are 0 at the end.
static CHANNELS: [AtomicU32; SERVERS] = [const { AtomicU32::new(0) }; SERVERS];
static NUMBERS: [AtomicU64; SERVERS] = [const { AtomicU64::new(0) }; SERVERS];
/// How many questions had an answer, and how many did not.
static ANSWERS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn ask_them(own: Own) {
    let mut random = Random(own.number);
    loop {
        let index = random.below(SERVERS as u64) as usize;
        MUTEX.lock(own.me);
        let current = CHANNELS[index].load(Ordering::Relaxed);
        let number = NUMBERS[index].load(Ordering::Relaxed);
        let channel = copy(Handle(current), Rights::WRITE.and(Rights::WAIT));
        MUTEX.unlock();
        if current == 0 {
            return;
        }
        let channel = Owned::new(channel.expect("it is open while it is there"));
        for _ in 0..1 + random.below(5) {
            if ask_one(channel.get(), random.next(), number) {
                ANSWERS[0].fetch_add(1, Ordering::Relaxed);
                continue;
            }
            ANSWERS[1].fetch_add(1, Ordering::Relaxed);
            // It is ending, or it already has.
            wait_for(ConditionKind::CLOSED, channel.get(), soon()).expect("nobody else has the other side");
            let list = [not_same(&CHANNELS[index], current, Handle(0))];
            wait_any(&list, soon()).expect("another one takes its place");
            break;
        }
    }
}

/// Whether there was an answer.
fn ask_one(channel: Handle, question: u64, number: u64) -> bool {
    let memory = Owned::new(create_memory(PAGE).expect("there is memory"));
    let handles = [memory.get()];
    let handles = &handles[..question as usize % 2];
    let mut letter = Letter::EMPTY;
    letter.write(&question.to_le_bytes(), handles);
    let result = ask(channel, &mut letter, soon());
    // What was sent is gone, and the rest is still here.
    let was_sent = letter.bytes() != question.to_le_bytes() || result.is_ok();
    assert_eq!(copy(memory.get(), Rights::NONE).map(Owned::new).is_ok(), handles.is_empty() || !was_sent);
    match result {
        Ok(()) => {
            assert_eq!(
                letter.bytes(),
                (question ^ number).to_le_bytes(),
                "it is the answer to something else"
            );
            assert_eq!(letter.handles().len(), handles.len());
            letter.handles().iter().for_each(|handle| close(*handle).expect("it came back"));
            true
        }
        Err(Error::CLOSED) => false,
        Err(error) => panic!("{error:?}"),
    }
}

fn replace_those_that_fail(seed: u64, own: OwnObjects, starter: Starter) {
    const ENDINGS: u64 = 40;
    let before = open_handles();
    let mut random = Random(seed);
    let mut next = seed << 32;
    let mut start = || {
        next += 1;
        let what = FAILS | next << DETAIL_SHIFT;
        let child = starter.start("probe", what, LIMITS, Given::default());
        (next, child.expect("there is memory"))
    };
    let publish = |index: usize, number: u64, channel: Handle| {
        NUMBERS[index].store(number, Ordering::Relaxed);
        CHANNELS[index].store(channel.0, Ordering::Relaxed);
        wake(&CHANNELS[index], u64::MAX, 0).expect("it is a word");
    };
    let mut servers = [(); SERVERS].map(|()| start());
    for (index, (number, child)) in servers.iter().enumerate() {
        publish(index, *number, child.channel.get());
    }
    let mut team = Team::new(own.process, own.space, 32);
    // They lock the mutex with the thread, and this one has none.
    let me = team.start(|_| (), 0);
    (0..4).for_each(|_| _ = team.start(ask_them, random.next()));
    let mut endings = 0;
    while endings < ENDINGS {
        let list = [0, 1, 2].map(|index: usize| on(ConditionKind::ENDED, servers[index].1.process.get()));
        let index = match wait_any(&list, after(random.below(20 * MS))) {
            Ok(index) => index,
            Err(Error::TIMED_OUT) => {
                let way = |(number, _): &(u64, Child)| *number as usize % WAYS.len();
                if let Some(index) = servers.iter().position(|server| way(server) == GOES_ON) {
                    kill(servers[index].1.process.get()).expect("it can");
                    wait_any(&list[index..=index], soon()).expect("it ends soon");
                    index
                } else {
                    continue;
                }
            }
            Err(error) => panic!("{error:?}"),
        };
        let (number, Child { process, channel, .. }) = &servers[index];
        let way = *number as usize % WAYS.len();
        assert_eq!(status(process.get()), Ok(WAYS[way].0), "way {way}");
        // When it is over, there is nothing left of it.
        assert_eq!(wait_for(ConditionKind::CLOSED, channel.get(), NOW), Ok(()));
        endings += 1;
        let server = start();
        MUTEX.lock(me);
        publish(index, server.0, server.1.channel.get());
        MUTEX.unlock();
        servers[index] = server;
    }
    MUTEX.lock(me);
    (0..SERVERS).for_each(|index| publish(index, 0, Handle(0)));
    MUTEX.unlock();
    // Some may be waiting for an answer.
    drop(servers);
    team.join();
    drop(team);
    assert_eq!(open_handles(), before);
    let [answers, failures] = [0, 1].map(|index: usize| ANSWERS[index].load(Ordering::Relaxed));
    assert!(answers > 0 && failures > 0);
    log!("self-test: {ENDINGS} programs failed; {answers} questions had an answer, and {failures} did not");
}
