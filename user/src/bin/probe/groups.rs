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

//! Groups of programs: what they can use, and how they end.

use core::arch::naked_asm;
use core::hint::spin_loop;
use core::sync::atomic::{AtomicU64, Ordering};

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{Given, Own, receive_own};
use system::groups::*;
use system::messages::{create_channel, send};
use system::objects::*;
use system::waits::*;
use system::{call, log};

use crate::guests::{Machine, create_program};
use crate::objects::*;
use crate::team::{MS, SECOND, close_all, sleep, soon};

/// Writes 1 in the first page that its parent has left there, once there is something in the second one.
pub const WRITES_LATER: u64 = CHILDREN + 12;
/// Asks for something without stopping: the detail says what. In the memory that its parent has left,
/// it counts how many it has got, and then how many times it could not have more.
pub const GREEDY: u64 = CHILDREN + 13;
/// Works without stopping: the detail says how. In the memory that its parent has left, each kind counts
/// what it does.
pub const BUSY: u64 = CHILDREN + 14;

/// Where this program and its children have what they share.
const SHARED: u64 = 0x5800_0000;

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
/// What the kernel may keep for the next objects of a group while it is open.
const KEPT: u64 = 128 * KIB;

pub fn use_them(process: Handle, space: Handle) {
    check_mistakes(process, space);
    limits();
    nested();
    closing(space);
    what_others_keep(space);
    no_memory_to_write(space);
    greed(space);
    many_threads(space);
    no_memory_for_another_system(space);
    log!("self-test: groups only had what they could, and nothing was left of them");
}

fn check_mistakes(process: Handle, space: Handle) {
    let group = create_group(OWN).expect("there is memory");
    let (wrong, closed) = (Err(Error::WRONG_OBJECT), Err(Error::BAD_HANDLE));
    for (handle, expected) in [(process, wrong), (space, wrong), (Handle(1 << 20 | 1), closed)] {
        assert_eq!(create_group(handle), expected);
        assert_eq!(create_memory_in(handle, PAGE), expected);
        assert_eq!(create_space_in(handle), expected);
        assert_eq!(create_process_in(handle, space), expected);
        assert_eq!(clone_space_in(handle, space), expected);
        assert_eq!(set_limit(handle, MEMORY, 0).map(|()| handle), expected);
        assert_eq!(used(handle, MEMORY).map(|_| handle), expected);
    }
    assert_eq!(set_limit(OWN, MEMORY, NO_LIMIT), Err(Error::BAD_HANDLE), "nobody decides about their own");
    let bad_argument = Err(Error::BAD_ARGUMENT);
    for resource in [2, u64::MAX] {
        assert_eq!(set_limit(group, resource, 0), bad_argument);
        assert_eq!(used(group, resource).map(drop), bad_argument);
    }
    // SAFETY: nothing changes.
    let strange = unsafe { call(LOOK_AT_GROUP, [group.0.into(), MEMORY, 2]) };
    assert_eq!(strange.map(drop), bad_argument);

    let without = |right| copy(group, first_rights::GROUP.without(right)).expect("there are fewer");
    let denied = Err(Error::NO_PERMISSION);
    let weak = without(Rights::CONTROL);
    assert_eq!(create_group(weak), denied);
    assert_eq!(create_memory_in(weak, PAGE), denied);
    assert_eq!(set_limit(weak, MEMORY, 0).map(|()| weak), denied);
    assert_eq!(kill(weak).map(|()| weak), denied);
    assert_eq!(used(weak, MEMORY), Ok(0));
    let blind = without(Rights::WAIT);
    assert_eq!([used(blind, MEMORY).map(drop), status(blind).map(drop)], [Err(Error::NO_PERMISSION); 2]);
    assert_eq!(status(group), Ok(Status::NOT_ENDED));
    // While there is a handle, it goes on.
    close_all([group, blind]);
    assert_eq!(status(weak), Ok(Status::NOT_ENDED));
    close(weak).expect("it is open");
    let events = open_group_with(NO_LIMIT, NO_LIMIT);
    assert_eq!(signal(events), Err(Error::WRONG_OBJECT));
    close(events).expect("it is open");
}

fn open_group_with(memory: u64, threads: u64) -> Handle {
    let group = create_group(OWN).expect("there is memory");
    set_limit(group, MEMORY, memory).expect("it can");
    set_limit(group, THREADS, threads).expect("it can");
    group
}

fn limits() {
    const HALF: u64 = 512 * KIB;
    let group = open_group_with(MIB, 5);
    assert_eq!([MEMORY, THREADS].map(|what| limit(group, what)), [Ok(MIB), Ok(5)]);
    let first = create_memory_in(group, HALF).expect("it fits");
    let with_one = used(group, MEMORY).expect("it can be asked");
    assert!((HALF..HALF + KEPT).contains(&with_one), "{with_one}");
    let no_memory = Err(Error::OUT_OF_MEMORY);
    // This is not only what it asks for: what the kernel needs counts too.
    assert_eq!(create_memory_in(group, HALF), no_memory);
    let inner = create_group(group).expect("it fits");
    assert_eq!(limit(inner, MEMORY), Ok(NO_LIMIT));
    assert_eq!(create_memory_in(inner, HALF), no_memory, "it also counts for the one that contains it");
    let second = create_memory_in(inner, HALF / 4).expect("it fits");
    assert!(used(inner, MEMORY).expect("it can be asked") >= HALF / 4);
    assert!(used(group, MEMORY).expect("it can be asked") >= HALF + HALF / 4);
    assert!(used(OWN, MEMORY).expect("it can be asked") >= HALF + HALF / 4);
    close(create_memory(HALF).expect("others go on")).expect("it is open");
    // The limit of the inner one matters too.
    set_limit(group, MEMORY, NO_LIMIT).expect("it can");
    set_limit(inner, MEMORY, HALF).expect("it can");
    assert_eq!(create_memory_in(inner, HALF), no_memory);
    let third = create_memory_in(group, HALF).expect("it has more now");
    // Nobody loses what they have.
    set_limit(group, MEMORY, 0).expect("it can");
    assert_eq!([create_memory_in(group, PAGE), create_space_in(group), create_group(group)], [no_memory; 3]);
    close_all([first, second, third, inner]);
    let left = used(group, MEMORY).expect("it can be asked");
    assert!(left <= KEPT, "{left}");
    close(group).expect("it is open");
}

fn nested() {
    let mut groups = [OWN; MAX_DEPTH + 1];
    for depth in 1..groups.len() {
        groups[depth] = create_group(groups[depth - 1]).expect("they are not so many");
    }
    let last = groups[MAX_DEPTH];
    assert_eq!(create_group(last), Err(Error::FULL));
    let empty = create_group(groups[3]).expect("they are not so many");
    kill(groups[2]).expect("it can");
    wait_all(&groups.map(|group| on(ConditionKind::ENDED, group))[2..], soon()).expect("they were empty");
    assert_eq!(status(empty), Ok(Status::ENDED));
    assert_eq!(status(groups[1]), Ok(Status::NOT_ENDED));
    for closed in [groups[2], last] {
        assert_eq!([create_group(closed), create_memory_in(closed, PAGE)], [Err(Error::ENDED); 2]);
    }
    kill(last).expect("it already was");
    close_all(groups.into_iter().skip(1).chain([empty]));
}

/// A child of that kind, with that memory. It starts when it gets its own process and space through the
/// channel that this gives.
fn start_with_its_own(
    group: Handle,
    space: Handle,
    memory: Handle,
    [kind, what]: [u64; 2],
) -> (Handle, Handle, Letter) {
    let child = create_space_in(group).expect("there is memory");
    map(child, SHARED, memory, 0, PAGE, RW).expect("the space was empty");
    let its_space = copy(child, first_rights::SPACE).expect("the same rights");
    let [channel, its_channel] = create_channel().expect("there is memory");
    let process = start_child_in(group, child, space, kind, what, Some(its_channel));
    let its_process = copy(process, first_rights::PROCESS).expect("the same rights");
    let mut letter = Letter::EMPTY;
    Given::default().write(&mut letter, [its_process, its_space], 1);
    (process, channel, letter)
}

fn closing(space: Handle) {
    // Whoever is in the middle of something, waiting, or in a group inside. One has not even started.
    let group = create_group(OWN).expect("there is memory");
    let inner = create_group(group).expect("there is memory");
    let start = |group, what| {
        start_child_in(group, create_space_in(group).expect("there is memory"), space, what, 0, None)
    };
    let mut children =
        [start(group, NEVER_ENDS), start(group, WAITS_FOR_NOTHING), start(inner, NEVER_ENDS), Handle(0)];
    children[3] = create_process_in(inner, space).expect("there is memory");
    assert_eq!(used(group, THREADS), Ok(3));
    let ended = start(group, EXITS);
    let on_end = |handle| on(ConditionKind::ENDED, handle);
    wait_any(&[on_end(ended)], soon()).expect("it ends soon");
    // Nobody remembers it.
    close(inner).expect("it is open");
    wait_all(&[on_end(children[2]), on_end(children[3])], soon()).expect("they end soon");
    assert_eq!(status(group), Ok(Status::NOT_ENDED));
    assert_eq!(status(children[0]), Ok(Status::NOT_ENDED));
    kill(group).expect("it can");
    wait_any(&[on_end(group)], soon()).expect("it ends soon");
    assert_eq!(children.map(status), [Ok(Status::KILLED); 4], "all of them have ended before it");
    assert_eq!(status(ended), Ok(Status::exited(0)));
    assert_eq!(create_process_in(group, space), Err(Error::ENDED));
    // What is left of a process, while there are handles to it.
    assert!(used(group, MEMORY).expect("it can be asked") > 0);
    close_all(children.into_iter().chain([ended]));
    empties(group);
    close(group).expect("it is open");

    // It can keep itself, but then nobody else can end it.
    let group = create_group(OWN).expect("there is memory");
    let its_space = create_space_in(group).expect("there is memory");
    let sent = copy(group, first_rights::GROUP).expect("the same rights");
    let child = start_child_in(group, its_space, space, WAITS_FOR_NOTHING, 0, Some(sent));
    close(group).expect("it is open");
    sleep(5 * MS);
    assert_eq!(status(child), Ok(Status::NOT_ENDED));
    kill(child).expect("it can");
    wait_any(&[on_end(child)], soon()).expect("it ends soon");
    close(child).expect("it is open");
}

/// Everything comes back, although the last things can take a moment.
fn empties(group: Handle) {
    let limit = soon();
    while [MEMORY, THREADS].map(|what| used(group, what)) != [Ok(0); 2] {
        assert!(now() < limit, "{:?} bytes are not back", used(group, MEMORY));
        sleep(MS);
    }
}

fn what_others_keep(space: Handle) {
    let outer = create_group(OWN).expect("there is memory");
    let group = create_group(outer).expect("there is memory");
    let memory = create_memory_in(group, 300 * PAGE).expect("there is memory");
    map(space, SHARED, memory, 0, 300 * PAGE, RW).expect("nothing uses these addresses");
    let word = at_here(299);
    word.store(7, Ordering::Relaxed);
    kill(group).expect("it can");
    wait_for(ConditionKind::ENDED, group, soon()).expect("it was empty");
    close_all([memory, group]);
    // It is still here, and it still counts for whoever let the other one have it.
    assert_eq!(word.load(Ordering::Relaxed), 7);
    assert!(used(outer, MEMORY).expect("it can be asked") >= 300 * PAGE);
    // SAFETY: nothing else uses it.
    unsafe { unmap(space, SHARED, 300 * PAGE) }.expect("it is there");
    let left = used(outer, MEMORY).expect("it can be asked");
    assert!(left <= KEPT, "{left}");
    close(outer).expect("it is open");
}

/// A word at the start of a page, from [`SHARED`].
fn at_here(page: u64) -> &'static AtomicU64 {
    // SAFETY: whoever uses this has put some memory there, and any number is valid.
    unsafe { &*((SHARED + page * PAGE) as *const AtomicU64) }
}

/// Those of the first page.
fn at_here_word(index: usize) -> &'static AtomicU64 {
    // SAFETY: as above.
    unsafe { &*(SHARED as *const AtomicU64).add(index) }
}

/// Writing in a page that is shared with a copy needs another one, and there is no call to answer.
fn no_memory_to_write(space: Handle) {
    let group = create_group(OWN).expect("there is memory");
    // One of our own programs cannot go on.
    let memory = create_memory(2 * PAGE).expect("there is memory");
    map(space, SHARED, memory, 0, 2 * PAGE, RW).expect("nothing uses these addresses");
    let start = || {
        let child = create_space_in(group).expect("there is memory");
        map_as(COPIED, child, SHARED, memory, 0, PAGE, RW).expect("the space was empty");
        map(child, SHARED + PAGE, memory, PAGE, PAGE, RW).expect("the space was empty");
        start_child_in(group, child, space, WRITES_LATER, 0, None)
    };
    for (limit, expected) in [(0, Status::OUT_OF_MEMORY), (NO_LIMIT, Status::exited(0))] {
        at_here(1).store(0, Ordering::Relaxed);
        let child = start();
        while at_here(1).load(Ordering::Relaxed) == 0 {
            spin_loop();
        }
        set_limit(group, MEMORY, limit).expect("it can");
        at_here(1).store(2, Ordering::Relaxed);
        wait_for(ConditionKind::ENDED, child, soon()).expect("it ends soon");
        assert_eq!(status(child), Ok(expected));
        assert_eq!(at_here(0).load(Ordering::Relaxed), 0, "it wrote in the memory of all");
        close(child).expect("it is open");
        set_limit(group, MEMORY, NO_LIMIT).expect("it can");
    }
    // SAFETY: nothing else uses it.
    unsafe { unmap(space, SHARED, 2 * PAGE) }.expect("it is there");
    close_all([memory, group]);
}

/// Those of another system can go on, if their translator finds some. After this, the lower part is of
/// that program.
fn no_memory_for_another_system(space: Handle) {
    const FOR_GUEST: u64 = 0x1000_0000;
    let group = create_group(OWN).expect("there is memory");
    let memory = create_memory(2 * PAGE).expect("there is memory");
    let its_space = create_program(space, memory);
    map_as(COPIED, its_space, FOR_GUEST, memory, 0, PAGE, RW).expect("nothing uses these addresses");
    let copy = clone_space_in(group, its_space).expect("there is memory");
    let mut machine = Machine::new(copy);
    assert_eq!(machine.load(FOR_GUEST), 0);
    set_limit(group, MEMORY, 0).expect("it can");
    assert_eq!(machine.try_to_store(FOR_GUEST, 5), Reason::MEMORY);
    assert_eq!(machine.enter(), Reason::MEMORY, "it tries again");
    assert_eq!(machine.fail_to_store(FOR_GUEST + PAGE).2, FOR_GUEST + PAGE, "this is something else");
    set_limit(group, MEMORY, NO_LIMIT).expect("it can");
    machine.store(FOR_GUEST, 5);
    assert_eq!(machine.load(FOR_GUEST), 5);
    kill(group).expect("it can");
    wait_for(ConditionKind::ENDED, group, soon()).expect("it was empty");
    // This thread still sees the space, so it still is there.
    assert_eq!(machine.load(FOR_GUEST), 5);
    let mut other = Machine::new(its_space);
    assert_eq!(other.load(FOR_GUEST), 0);
    close(copy).expect("it is open");
    empties(group);
    close_all([memory, its_space, group]);
}

pub fn write_later() {
    at_here(1).store(1, Ordering::Relaxed);
    while at_here(1).load(Ordering::Relaxed) != 2 {
        spin_loop();
    }
    at_here(0).store(1, Ordering::Relaxed);
}

/// What it is, and how to ask for it, with this process and its space.
type Want = (&'static str, fn(Handle, Handle));

/// What [`GREEDY`] can ask for.
const WANTS: [Want; 7] = [
    ("memory", want_memory),
    ("events", |_, _| want(|| create_event(0).map(drop))),
    ("threads", want_threads),
    ("threads that end", want_short_threads),
    ("processes and groups", |_, space| {
        want(|| {
            let group = create_group(OWN)?;
            create_process_in(group, space).map(drop)
        })
    }),
    ("messages", |_, _| want_messages()),
    ("page tables", |_, space| want_tables(space)),
];

/// Each group has less than what its programs want. Meanwhile, this one goes on as if nothing happened.
fn greed(space: Handle) {
    const LIMIT_OF_MEMORY: u64 = 16 * MIB;
    const LIMIT_OF_THREADS: u64 = 200;
    let memory = create_memory(PAGE).expect("there is memory");
    map(space, SHARED, memory, 0, PAGE, RW).expect("nothing uses these addresses");
    let counts = [0, 1].map(at_here_word);
    let own = [MEMORY, THREADS].map(|what| used(OWN, what).expect("it can be asked"));
    for (index, (name, _)) in WANTS.iter().enumerate() {
        counts.iter().for_each(|count| count.store(0, Ordering::Relaxed));
        let group = open_group_with(LIMIT_OF_MEMORY, LIMIT_OF_THREADS);
        let start = || start_with_its_own(group, space, memory, [GREEDY, index as u64]);
        // The first one would leave nothing to start the second one.
        let children = [start(), start()].map(|(process, channel, letter)| {
            send(channel, &letter).expect("there is room");
            close(channel).expect("it is open");
            process
        });
        // A few times more than when it was the first time.
        let limit = soon();
        while counts[1].load(Ordering::Relaxed) < 10 {
            assert!(now() < limit, "it still gets more {name}");
            work(space);
        }
        let [memory_now, threads] = [MEMORY, THREADS].map(|what| used(group, what).expect("it can be asked"));
        // A call can need a little more until it returns.
        assert!(memory_now <= LIMIT_OF_MEMORY + 8 * 160 * KIB, "{name}: {memory_now}");
        assert!(threads <= LIMIT_OF_THREADS, "{name}: {threads}");
        for child in children {
            assert_eq!(status(child), Ok(Status::NOT_ENDED), "{name}");
        }
        let count = counts[0].load(Ordering::Relaxed);
        let start = now();
        kill(group).expect("it can");
        wait_for(ConditionKind::ENDED, group, soon()).expect("it ends soon");
        let time = now() - start;
        assert!(time < 5 * SECOND, "{name}: {time}");
        close_all(children);
        empties(group);
        log!("{count} {name}, closed in {} us", time / 1000);
        close(group).expect("it is open");
    }
    // SAFETY: nothing else uses it.
    unsafe { unmap(space, SHARED, PAGE) }.expect("it is there");
    close(memory).expect("it is open");
    let now = [MEMORY, THREADS].map(|what| used(OWN, what).expect("it can be asked"));
    assert!(now[0] <= own[0] + KEPT && now[1] <= own[1], "{own:?} before, {now:?} after");
}

/// What [`BUSY`] can be. The number is the word where each one counts, far from the others.
const ALONE: u64 = 0;
const MANY: u64 = 64;
const SHORT: u64 = 128;
/// How many there are of [`MANY`].
const WORKERS: u64 = 2000;

/// A group gets the same time with many threads, or if it starts others without stopping, as with one in
/// each CPU.
fn many_threads(space: Handle) {
    const TIME: u64 = 2 * SECOND;
    let memory = create_memory(PAGE).expect("there is memory");
    map(space, SHARED, memory, 0, PAGE, RW).expect("nothing uses these addresses");
    let kinds = [ALONE, MANY, SHORT];
    let groups = kinds.map(|kind| {
        let group = open_group_with(NO_LIMIT, WORKERS + 1);
        let (process, channel, letter) = start_with_its_own(group, space, memory, [BUSY, kind]);
        send(channel, &letter).expect("there is room");
        close_all([process, channel]);
        group
    });
    let count = || kinds.map(|kind| at_here_word(kind as usize).load(Ordering::Relaxed));
    let limit = soon();
    while count().contains(&0) || used(groups[1], THREADS) != Ok(WORKERS + 1) {
        assert!(now() < limit, "somebody does nothing: {:?}", count());
        sleep(10 * MS);
    }
    let before = count();
    sleep(TIME);
    let after = count();
    for group in groups {
        kill(group).expect("it can");
        wait_for(ConditionKind::ENDED, group, soon()).expect("it ends soon");
        empties(group);
    }
    close_all(groups);
    // SAFETY: nothing else uses it.
    unsafe { unmap(space, SHARED, PAGE) }.expect("it is there");
    close(memory).expect("it is open");
    let [alone, many, short] = [0, 1, 2].map(|index| after[index] - before[index]);
    let shares = [alone, short].map(|work| work * 100 / many);
    let [one, short_ones] = shares;
    log!("one thread did {one} % of what {WORKERS} of another group did, and short ones, {short_ones} %");
    // There are 4 CPUs, so the first one should be 25. Making threads is work too, and it is not counted.
    assert!((10..=40).contains(&one) && short_ones <= 120, "{alone}, {many} and {short}");
}

/// Counts something in a word each time that it has worked for a while.
#[unsafe(naked)]
extern "sysv64" fn work_for_ever(word: &AtomicU64) -> ! {
    naked_asm!("2: mov ecx, 10000", "3: dec ecx", "jnz 3b", "lock inc qword ptr [rdi]", "jmp 2b")
}

/// The same for those of [`MANY`], from when they all are there: those that already work would leave little
/// time to start the rest.
#[unsafe(naked)]
extern "sysv64" fn work_after(start: &Condition) -> ! {
    naked_asm!(
        "mov rsi, rdi", "mov edi, {any}", "mov edx, 1", "mov r10, -1", "mov eax, {wait}", "syscall",
        "mov rdi, {word}", "jmp {work}", any = const ANY, wait = const WAIT,
        word = const SHARED + 8 * MANY, work = sym work_for_ever
    )
}

/// The same as [`work_for_ever`], once.
#[unsafe(naked)]
extern "sysv64" fn work_and_end(word: &AtomicU64) -> ! {
    naked_asm!(
        "mov ecx, 10000", "2: dec ecx", "jnz 2b", "lock inc qword ptr [rdi]", "mov eax, {}", "syscall",
        "ud2", const EXIT_THREAD
    )
}

/// See [`BUSY`].
pub fn be_busy(kind: u64, channel: Handle) {
    let Own { process, .. } = wait_for_own(channel);
    let word = at_here_word(kind as usize);
    if kind == SHORT {
        let start = || start_with_number(process, work_and_end as *const () as u64, &raw const *word as u64);
        loop {
            // Sometimes there are as many as there can be.
            start().into_iter().for_each(|thread| close(thread).expect("it is open"));
        }
    }
    if kind == MANY {
        let event = create_event(MANUAL).expect("there is memory");
        let all_are_there = on(ConditionKind::ACTIVE, event);
        let start =
            || start_with_number(process, work_after as *const () as u64, &raw const all_are_there as u64);
        (0..WORKERS).for_each(|_| _ = start().expect("there is room"));
        signal(event).expect("it is open");
        wait_any(&[], NEVER).expect("nothing ends this");
    }
    work_for_ever(word);
}

/// What any program does.
fn work(space: Handle) {
    let child = start_child(space, EXITS, 5, None);
    wait_for(ConditionKind::ENDED, child, soon()).expect("it ends soon");
    assert_eq!(status(child), Ok(Status::exited(5)));
    let memory = create_memory(MIB).expect("there is memory");
    let [one, other] = create_channel().expect("there is memory");
    send(one, &Letter::EMPTY).expect("there is room");
    close_all([child, memory, one, other]);
}

fn wait_for_own(channel: Handle) -> Own {
    wait_for(ConditionKind::MESSAGE, channel, soon()).expect("whoever started this sends it");
    receive_own(channel).expect("it is there")
}

/// See [`GREEDY`].
pub fn be_greedy(what: u64, channel: Handle) {
    let own = wait_for_own(channel);
    WANTS[what as usize].1(own.process, own.space)
}

/// What it got, and what it could not have, of all those that want the same.
fn count(got_it: bool) {
    at_here_word(usize::from(!got_it)).fetch_add(1, Ordering::Relaxed);
}

fn want(ask: impl Fn() -> Result<(), Error>) {
    loop {
        let result = ask();
        // Its own group can end before it does.
        let is_right = matches!(result, Ok(()) | Err(Error::OUT_OF_MEMORY | Error::FULL | Error::ENDED));
        assert!(is_right, "{result:?}");
        count(result.is_ok());
    }
}

fn want_memory(_: Handle, _: Handle) {
    let mut size = MIB;
    while size > PAGE {
        match create_memory(size) {
            Ok(_) => count(true),
            Err(_) => size /= 2,
        }
    }
    want(|| create_memory(PAGE).map(drop));
}

/// Without a stack, which would need more memory.
#[unsafe(naked)]
extern "sysv64" fn wait_without_stack() -> ! {
    naked_asm!(
        "2: mov eax, {wait}", "mov edi, {any}", "xor esi, esi", "xor edx, edx", "mov r10, -1", "syscall",
        "jmp 2b", wait = const WAIT, any = const ANY
    )
}

#[unsafe(naked)]
extern "sysv64" fn end_without_stack() -> ! {
    naked_asm!("mov eax, {}", "syscall", "ud2", const EXIT_THREAD)
}

fn start_without_stack(process: Handle, code: extern "sysv64" fn() -> !) -> Result<Handle, Error> {
    start_with_number(process, code as *const () as u64, 0)
}

fn start_with_number(process: Handle, code: u64, number: u64) -> Result<Handle, Error> {
    let start = Start { code, number, ..Start::default() };
    // SAFETY: that code does not need one.
    unsafe { start_thread(process, start) }
}

fn want_threads(process: Handle, _: Handle) {
    want(|| start_without_stack(process, wait_without_stack).map(drop));
}

/// They may never be too many at once, but the kernel has to clean up after each of them.
fn want_short_threads(process: Handle, _: Handle) {
    loop {
        for _ in 0..100 {
            if let Ok(thread) = start_without_stack(process, end_without_stack) {
                close(thread).expect("it is open");
                count(true);
            }
        }
        count(false);
    }
}

fn want_messages() {
    want(|| {
        let [one, _] = create_channel()?;
        let mut letter = Letter::EMPTY;
        letter.write(&[1; Letter::MAX_LEN], &[]);
        (0..MAX_QUEUED).try_for_each(|_| send(one, &letter))
    });
}

/// Each one needs another table, of a page, and there is only one page to see there.
fn want_tables(space: Handle) {
    let memory = create_memory(PAGE).expect("there is memory");
    let next = AtomicU64::new(0x1000_0000_0000);
    want(|| {
        let address = next.fetch_add(2 * MIB, Ordering::Relaxed);
        map(space, address, memory, 0, PAGE, Rights::READ)
    });
}
