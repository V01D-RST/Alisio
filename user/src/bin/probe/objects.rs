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

//! Uses the objects of the kernel as they should be used, and as they should not.

use core::hint::spin_loop;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::groups::OWN;
use system::messages::{ask, create_channel, receive, send};
use system::objects::*;
use system::waits::{create_event, on};
use system::{call, exit, log};

use crate::failures::{self, FAILS};
use crate::team::{close_all, soon};
use crate::{
    built_in, console, devices, disks, drivers, family, finders, groups, load, messages, requests, services,
    usb, waits,
};

/// Exits at once, with the detail as its code.
pub const EXITS: u64 = CHILDREN;
/// Its handle is for memory that it can only read, and to copy. The detail is a handle that its
/// parent has.
const SNOOPS: u64 = CHILDREN + 1;
/// Writes 1 where its parent may have left some memory.
const WRITES: u64 = CHILDREN + 2;
pub const NEVER_ENDS: u64 = CHILDREN + 3;
/// Only its thread ends.
const LEAVES: u64 = CHILDREN + 4;
/// Ends with the first number that is not 0 at the start of the memory that its parent has left.
pub const WAITS_FOR_WORD: u64 = CHILDREN + 5;
/// Waits for ever.
pub const WAITS_FOR_NOTHING: u64 = CHILDREN + 6;
/// The same, for the answer to a message in its channel.
pub const WAITS_FOR_ANSWER: u64 = CHILDREN + 7;
/// Answers all that comes to its channel, until the other side is closed.
pub const ANSWERS: u64 = CHILDREN + 8;
/// Receives a call and ends without answering.
pub const IGNORES: u64 = CHILDREN + 9;
/// Counts in the memory that it shares with its parent, one at a time.
pub const SHARES: u64 = CHILDREN + 10;

pub const PAGE: u64 = 4096;
pub const RW: Rights = Rights::READ.and(Rights::WRITE);
pub const RX: Rights = Rights::READ.and(Rights::EXECUTE);

/// Addresses that nothing else uses.
pub const HERE: u64 = 0x5000_0000;
pub const THERE: u64 = 0x6000_0000;

pub fn be_a_child(what: u64, detail: u64, given: Handle) {
    match what {
        EXITS => exit(detail as u32),
        SNOOPS => snoop(given, Handle(detail as u32)),
        WRITES => write(HERE, 1),
        NEVER_ENDS => loop {
            spin_loop();
        },
        LEAVES => exit_thread(),
        WAITS_FOR_WORD => waits::wait_for_word(),
        WAITS_FOR_NOTHING => {
            system::waits::wait_any(&[], NEVER).expect("nothing ends this");
        }
        WAITS_FOR_ANSWER => messages::wait_for_answer(given),
        ANSWERS => messages::answer_all(given),
        IGNORES => messages::ignore(given),
        SHARES => load::count_together(HERE),
        FAILS => failures::answer_some_and_fail(detail, given),
        groups::WRITES_LATER => groups::write_later(),
        groups::GREEDY => groups::be_greedy(detail, given),
        groups::BUSY => groups::be_busy(detail, given),
        services::COUNTS..=services::WRITES_A_LITTLE
        | services::FOLLOWS_THE_LOG
        | services::FOLLOWS_THE_LOG_TO_THE_END
        | services::ENDS_QUIETLY
        | services::FOLLOWS_WHAT_ONE_SAYS => services::be_one(what, given),
        devices::DRIVES => devices::drive(detail, given),
        built_in::DRIVES_BUILT_IN => built_in::drive(detail, given),
        console::READS_LINES
        | console::LIES_TO_THE_CONSOLE
        | console::FRAGILE_CONSOLE
        | console::FRAGILE_KEYBOARD
        | console::READS_AFTER_FAILURES => console::be_one(what, given),
        family::IS_A_PARENT..=family::HAS_A_DOOR | family::IS_ANOTHER_PARENT..=family::ADDS_ONE_AND_STAYS => {
            family::be_one(what, given)
        }
        requests::ASKS_INIT => requests::ask_init(given),
        finders::FINDS_DEVICES => finders::find_devices(given),
        finders::DRIVES_A_TOY => finders::be_a_toy(given),
        usb::ABUSES_USB => usb::abuse(given),
        usb::WAITS_FOR_THE_DRIVER => usb::wait_for_the_driver(given),
        disks::USES_A_DISK => disks::use_a_disk(given),
        disks::WAITS_FOR_THE_OWNER => disks::wait_for_the_owner(given),
        drivers::SERVES..=drivers::FAILS_AT_ONCE => drivers::be_one(what, detail, given),
        _ => panic!("nobody knows how to be the child {what}"),
    }
}

static EMPTY: Letter = Letter::EMPTY;

/// Every call that takes a handle, with one that is not of this program.
fn check_that_nothing_accepts(handle: Handle, expected: Error) {
    let number: u64 = handle.0.into();
    let read = Rights::READ.0.into();
    let letter = &raw const EMPTY as u64;
    let condition = on(ConditionKind::ACTIVE, handle);
    for (call_number, arguments) in [
        (CLOSE, [number, 0, 0, 0, 0, 0]),
        (COPY, [number, 0, 0, 0, 0, 0]),
        (MAP, [number, HERE, number, 0, PAGE, read]),
        (UNMAP, [number, HERE, PAGE, 0, 0, 0]),
        (CREATE_PROCESS, [number, 0, 0, 0, 0, 0]),
        (START_THREAD, [number, 0, 0, 0, 0, 0]),
        (KILL, [number, 0, 0, 0, 0, 0]),
        (STATUS, [number, 0, 0, 0, 0, 0]),
        (SIGNAL, [number, 0, 0, 0, 0, 0]),
        (CLEAR, [number, 0, 0, 0, 0, 0]),
        (SEND, [number, letter, 0, 0, 0, 0]),
        (RECEIVE, [number, letter, NOW, 0, 0, 0]),
        (CALL, [number, letter, NOW, 0, 0, 0]),
        (REPLY, [number, letter, 0, 0, 0, 0]),
        (WAIT, [ANY, &raw const condition as u64, 1, NOW, 0, 0]),
        (WAKE, [letter, 1, number, 0, 0, 0]),
        (REQUEUE, [letter, 0, 4, 1, letter, number]),
        (INTERRUPT, [number, 0, 0, 0, 0, 0]),
        (CLONE, [number, 0, 0, 0, 0, 0]),
        (CREATE_MEMORY, [PAGE, number, 0, 0, 0, 0]),
        (CREATE_SPACE, [number, 0, 0, 0, 0, 0]),
        (CREATE_GROUP, [number, 0, 0, 0, 0, 0]),
        (SET_LIMIT, [number, 0, 0, 0, 0, 0]),
        (LOOK_AT_GROUP, [number, 0, 0, 0, 0, 0]),
        (FIND_DEVICE, [number, 0, 0, 0, 0, 0]),
        (LOOK_AT_DEVICE, [number, 0, 0, 0, 0, 0]),
        (DRIVE, [number, 0, 0, 0, 0, 0]),
        (GET_REGISTERS, [number, 0, 0, 0, 0, 0]),
        (LISTEN, [number, 0, 0, 0, 0, 0]),
        (LEND, [number, number, 0, PAGE, read, HERE]),
        (READ_PORT, [number, 0, 0, 0, 0, 0]),
        (WRITE_PORT, [number, 0, 0, 0, 0, 0]),
        (READ_LOG, [number, 0, letter, 0, 0, 0]),
        (LOOK_AT_MACHINE, [number, ALL_MEMORY, 0, 0, 0, 0]),
    ] {
        let can_be_nobody = [WAKE, REQUEUE, CREATE_MEMORY, CREATE_SPACE, CREATE_GROUP, LOOK_AT_GROUP];
        if can_be_nobody.contains(&call_number) && number == 0 {
            continue; // or itself
        }
        // SAFETY: they must do nothing.
        let answer = unsafe { call(call_number, arguments) };
        assert_eq!(answer, Err(expected), "call {call_number} with {handle:x?}");
    }
}

fn snoop(given: Handle, of_parent: Handle) {
    assert_ne!(given, of_parent);
    check_that_nothing_accepts(of_parent, Error::BAD_HANDLE);
    assert_eq!(status(given), Err(Error::WRONG_OBJECT));
    let copy = copy(given, Rights::READ).expect("it can be copied");
    assert_eq!(system::objects::copy(given, RW), Err(Error::NO_PERMISSION));
    assert_eq!(system::objects::copy(copy, Rights::READ), Err(Error::NO_PERMISSION));
    // It can see the memory, but only in a space of its own making.
    let space = create_space().expect("there is memory");
    assert_eq!(map(space, HERE, given, 0, PAGE, RW), Err(Error::NO_PERMISSION));
    assert_eq!(map(space, HERE, given, 0, PAGE, RX), Err(Error::NO_PERMISSION));
    assert_eq!(map(space, HERE, copy, 0, PAGE, Rights::READ), Ok(()));
}

unsafe extern "C" {
    // From the linker script.
    static __text_start: u8;
    static __rodata_start: u8;
    static __data_start: u8;
    static __end: u8;
}

/// Where the code of this program starts.
pub fn code() -> u64 {
    &raw const __text_start as u64
}

/// Starts this same program again, in another process. `space` is the one of this program.
pub fn start_child(space: Handle, what: u64, detail: u64, given: Option<Handle>) -> Handle {
    let child = create_space().expect("there is memory");
    start_child_in(OWN, child, space, what, detail, given)
}

/// The same, in a group and in a space that may have something more.
pub fn start_child_in(
    group: Handle,
    child: Handle,
    space: Handle,
    what: u64,
    detail: u64,
    given: Option<Handle>,
) -> Handle {
    let [rodata, data, end] =
        [&raw const __rodata_start, &raw const __data_start, &raw const __end].map(|symbol| symbol as u64);
    for (start, end, access) in [(code(), rodata, RX), (rodata, data, Rights::READ), (data, end, RW)] {
        if start == end {
            continue;
        }
        let size = (end - start).next_multiple_of(PAGE);
        let memory = create_memory_in(group, size).expect("there is memory");
        map(space, HERE, memory, 0, size, RW).expect("nothing uses these addresses");
        // SAFETY: both have that size, and only this writes in the new one. The rest of the last
        // page also is of this program. Then nobody uses it.
        unsafe {
            (HERE as *mut u8).copy_from_nonoverlapping(start as *const u8, size as usize);
            unmap(space, HERE, size).expect("it is there");
        }
        map(child, start, memory, 0, size, access).expect("the space was empty");
        close(memory).expect("it is open");
    }
    let stack = create_memory_in(group, STACK_SIZE).expect("there is memory");
    map(child, STACK_END - STACK_SIZE, stack, 0, STACK_SIZE, RW).expect("the space was empty");
    close(stack).expect("it is open");
    let process = create_process_in(group, child).expect("there is memory");
    close(child).expect("it is open");
    let number = what | detail << DETAIL_SHIFT;
    let code = crate::_start as *const () as u64;
    // SAFETY: it is another program.
    let thread = unsafe {
        start_thread(process, Start { code, stack: STACK_END, number, given, is_background: false })
    };
    close(thread.expect("it is right")).expect("it is open");
    process
}

fn wait_for(handle: Handle) -> Status {
    system::waits::wait_for(ConditionKind::ENDED, handle, soon()).expect("it ends soon");
    let status = status(handle).expect("it allows it");
    assert_ne!(status, Status::NOT_ENDED);
    status
}

pub fn use_them(process: Handle, space: Handle) {
    check_handles();
    check_rights(process, space);
    check_memory(space);
    check_children(space);
    check_threads(process, space);
    log!("self-test: objects only do what they are asked for by whoever can");
}

fn check_handles() {
    let memory = create_memory(PAGE).expect("there is memory");
    let other = copy(memory, Rights::ALL.without(rest_of(first_rights::MEMORY))).expect("the same rights");
    assert_ne!(memory, other);
    assert_eq!(close(memory), Ok(()));
    for wrong in [memory, Handle(0), Handle(other.0 ^ 1), Handle(other.0 ^ 1 << 31), Handle(u32::MAX)] {
        check_that_nothing_accepts(wrong, Error::BAD_HANDLE);
    }
    // SAFETY: it must do nothing.
    let too_long = unsafe { call(CLOSE, [u64::from(other.0) | 1 << 32]) };
    assert_eq!(too_long, Err(Error::BAD_HANDLE));
    assert_eq!(close(other), Ok(()));
}

fn rest_of(rights: Rights) -> Rights {
    Rights::ALL.without(rights)
}

/// Each call accepts exactly what it needs.
fn check_rights(process: Handle, space: Handle) {
    let memory = create_memory(PAGE).expect("there is memory");
    let without = |handle, all: Rights, right| copy(handle, all.without(right)).expect("there are fewer");
    let weak_memory = |right| without(memory, first_rights::MEMORY, right);
    let weak_space = without(space, first_rights::SPACE, Rights::CONTROL);
    let weak_process = without(process, first_rights::PROCESS, Rights::CONTROL);
    let child = create_space().expect("there is memory");

    let denied = Err(Error::NO_PERMISSION);
    assert_eq!(map(weak_space, HERE, memory, 0, PAGE, Rights::READ), denied);
    // SAFETY: there is nothing there, and it must do nothing.
    assert_eq!(unsafe { unmap(weak_space, HERE, PAGE) }, denied);
    assert_eq!(create_process(weak_space).map(drop), denied);
    assert_eq!(kill(weak_process), denied);
    // SAFETY: as above.
    assert_eq!(unsafe { start_thread(weak_process, Start::default()) }.map(drop), denied);
    assert_eq!(status(weak_process), Ok(Status::NOT_ENDED));
    assert_eq!(status(without(process, first_rights::PROCESS, Rights::WAIT)).map(drop), denied);
    for (right, access) in [(Rights::READ, Rights::READ), (Rights::WRITE, RW), (Rights::EXECUTE, RX)] {
        assert_eq!(map(child, HERE, weak_memory(right), 0, PAGE, access), denied, "{right:?}");
    }
    assert_eq!(copy(weak_memory(Rights::COPY), Rights::NONE).map(drop), denied);
    // SAFETY: as above.
    let sent = unsafe {
        start_thread(process, Start { given: Some(weak_memory(Rights::SEND)), ..Start::default() })
    };
    assert_eq!(sent.map(drop), denied);
    assert_eq!(copy(space, Rights(1 << 8)).map(drop), Err(Error::BAD_ARGUMENT));

    // SAFETY: as above.
    let started = unsafe { call(START_THREAD, [process.0.into(), 0, 0, 0, 0, 2]) };
    assert_eq!(started, Err(Error::BAD_ARGUMENT), "there is no such importance");

    check_kinds(memory, space, process);
}

fn check_kinds(memory: Handle, space: Handle, process: Handle) {
    let wrong = Err(Error::WRONG_OBJECT);
    for not_space in [memory, process] {
        assert_eq!(map(not_space, HERE, memory, 0, PAGE, Rights::READ), wrong);
        // SAFETY: it must do nothing.
        assert_eq!(unsafe { unmap(not_space, HERE, PAGE) }, wrong);
        assert_eq!(create_process(not_space).map(drop), wrong);
    }
    for not_process in [memory, space] {
        assert_eq!(kill(not_process), wrong);
        assert_eq!(status(not_process).map(drop), wrong);
        // SAFETY: as above.
        assert_eq!(unsafe { start_thread(not_process, Start::default()) }.map(drop), wrong);
    }
    assert_eq!(map(space, HERE, space, 0, PAGE, Rights::READ), wrong);
}

fn read(address: u64) -> u64 {
    // SAFETY: there should be memory there. If not, or if it is not for this, the program ends.
    unsafe { (address as *const u64).read_volatile() }
}

fn write(address: u64, value: u64) {
    // SAFETY: as in `read`, and nothing else uses it.
    unsafe { (address as *mut u64).write_volatile(value) };
}

fn check_memory(space: Handle) {
    let (bad_argument, bad_address) = (Err(Error::BAD_ARGUMENT), Err(Error::BAD_ADDRESS));
    for size in [0, 1, PAGE - 1, PAGE + 1, u64::MAX] {
        assert_eq!(create_memory(size).map(drop), bad_argument, "{size:#x}");
    }
    for size in [1 << 40, 1 << 63] {
        assert_eq!(create_memory(size).map(drop), Err(Error::OUT_OF_MEMORY), "{size:#x}");
    }
    // More than what a single table reaches, and across two of them.
    const PAGES: u64 = 700;
    let start = HERE - 3 * PAGE;
    let memory = create_memory(PAGES * PAGE).expect("there is memory");
    for (address, offset, size, access, expected) in [
        (start + 1, 0, PAGE, RW, bad_argument),
        (start, 1, PAGE, RW, bad_argument),
        (start, 0, PAGE + 1, RW, bad_argument),
        (start, 0, 0, RW, bad_argument),
        (start, PAGE, PAGES * PAGE, RW, bad_argument),
        (start, u64::MAX - PAGE + 1, PAGE, RW, bad_argument),
        (start, 0, PAGE, Rights::NONE, bad_argument),
        (start, 0, PAGE, Rights::WRITE, bad_argument),
        (start, 0, PAGE, RW.and(Rights::EXECUTE), bad_argument),
        (0, 0, PAGE, RW, bad_address),
        (ADDRESSES.start - PAGE, 0, 2 * PAGE, RW, bad_address),
        (ADDRESSES.end, 0, PAGE, RW, bad_address),
        (1 << 47, 0, PAGE, RW, bad_address),
        (u64::MAX - PAGE + 1, 0, PAGE, RW, bad_address),
        (0xffff_8000_0000_0000, 0, PAGE, RW, bad_address),
        // Where the program itself is.
        (code(), 0, PAGE, RW, bad_address),
        (STACK_END - PAGE, 0, PAGE, RW, bad_address),
        (code() - PAGE, 0, 2 * PAGE, RW, bad_address),
    ] {
        assert_eq!(map(space, address, memory, offset, size, access), expected, "{size:#x} at {address:#x}");
    }

    let pages = || (0..PAGES).map(|page| page * PAGE);
    map(space, start, memory, 0, PAGES * PAGE, RW).expect("nothing uses these addresses");
    assert!(pages().all(|offset| read(start + offset) == 0), "it had something");
    pages().for_each(|offset| write(start + offset, offset + 1));
    // The same memory, in another order and without the first page.
    let size = (PAGES - 1) * PAGE;
    map(space, THERE, memory, PAGE, size, Rights::READ).expect("nothing uses these addresses");
    assert!(pages().skip(1).all(|offset| read(THERE + offset - PAGE) == offset + 1));
    // A hole, with something else inside.
    let hole = start + 10 * PAGE;
    // SAFETY: nothing is using it.
    unsafe { unmap(space, hole, 600 * PAGE) }.expect("it is there");
    assert_eq!(map(space, hole - PAGE, memory, 0, PAGE, RW), bad_address, "that page is still there");
    assert_eq!(map(space, hole + 600 * PAGE, memory, 0, PAGE, RW), bad_address);
    let other = create_memory(PAGE).expect("there is memory");
    map(space, hole + PAGE, other, 0, PAGE, RW).expect("there is a hole");
    assert_eq!(read(hole + PAGE), 0);
    write(hole + PAGE, 5);
    assert_eq!(read(THERE + 10 * PAGE), 11 * PAGE + 1, "it is not the same memory");
    for page in [0, 9, 610, 699] {
        assert_eq!(read(start + page * PAGE), page * PAGE + 1, "page {page}");
    }
    // It goes on while it can be seen.
    assert_eq!((close(memory), close(other)), (Ok(()), Ok(())));
    assert_eq!((read(THERE), read(hole + PAGE)), (PAGE + 1, 5));
    for (address, size) in [(start, PAGES * PAGE), (THERE, size), (THERE, size)] {
        // SAFETY: nothing is using it.
        assert_eq!(unsafe { unmap(space, address, size) }, Ok(()));
    }
}

fn check_children(space: Handle) {
    for code in [0, 7, u32::MAX] {
        let child = start_child(space, EXITS, code.into(), None);
        assert_eq!(wait_for(child), Status::exited(code));
        assert_eq!(kill(child), Ok(()), "it had already ended");
        assert_eq!(status(child), Ok(Status::exited(code)));
        let memory = create_memory(PAGE).expect("there is memory");
        // SAFETY: it must do nothing.
        let thread = unsafe { start_thread(child, Start { given: Some(memory), ..Start::default() }) };
        assert_eq!(thread, Err(Error::ENDED));
        assert_eq!(close(memory), Ok(()), "it was not sent");
        close(child).expect("it is open");
    }

    let memory = create_memory(PAGE).expect("there is memory");
    let weak = copy(memory, Rights::READ.and(Rights::COPY).and(Rights::SEND)).expect("there are fewer");
    let child = start_child(space, SNOOPS, memory.0.into(), Some(weak));
    assert_eq!(status(weak).map(drop), Err(Error::BAD_HANDLE), "it was sent");
    assert_eq!(wait_for(child), Status::exited(0));
    assert_eq!(close(memory), Ok(()), "nothing that the child did changed it");

    assert_eq!(wait_for(start_child(space, WRITES, 0, None)), Status::failed(14));
    // Two programs with the same memory, first as something that only one can change.
    let shared = create_memory(PAGE).expect("there is memory");
    map(space, THERE, shared, 0, PAGE, Rights::READ).expect("nothing uses these addresses");
    for (access, status, contents) in [(Rights::READ, Status::failed(14), 0), (RW, Status::exited(0), 1)] {
        let child = create_space().expect("there is memory");
        map(child, HERE, shared, 0, PAGE, access).expect("the space is empty");
        assert_eq!(wait_for(start_child_in(OWN, child, space, WRITES, 0, None)), status);
        assert_eq!(read(THERE), contents);
    }
    // SAFETY: nothing is using it.
    assert_eq!(unsafe { unmap(space, THERE, PAGE) }, Ok(()));
    assert_eq!(wait_for(start_child(space, LEAVES, 0, None)), Status::exited(0));
    let child = start_child(space, NEVER_ENDS, 0, None);
    assert_eq!(status(child), Ok(Status::NOT_ENDED));
    assert_eq!(kill(child), Ok(()));
    assert_eq!(wait_for(child), Status::KILLED);

    // Without any thread, it does not end until somebody says so.
    let empty = create_space().expect("there is memory");
    let child = create_process(empty).expect("there is memory");
    assert_eq!(status(child), Ok(Status::NOT_ENDED));
    assert_eq!(kill(child), Ok(()));
    assert_eq!(status(child), Ok(Status::KILLED));
}

/// With no room for the handle that a call gives, the one that it takes must stay.
pub fn fill_the_table(space: Handle) {
    let memory = create_memory(PAGE).expect("there is memory");
    let process = create_process(create_space().expect("there is memory")).expect("there is memory");
    // SAFETY: it is another program, which ends at once because it has no code.
    let give = |handle| unsafe {
        start_thread(process, Start { code: HERE, given: Some(handle), ..Start::default() })
    };
    let [left, right] = create_channel().expect("there is memory");
    let [client, server] = create_channel().expect("there is memory");
    let child = start_child(space, ANSWERS, 0, Some(server));
    let [asked, answerer] = create_channel().expect("there is memory");
    let waiting = start_child(space, WAITS_FOR_ANSWER, 0, Some(asked));
    let mut letter = Letter::EMPTY;
    let [one, two] = [(); 2].map(|()| create_event(0).expect("there is memory"));
    letter.write(b"both", &[one, two]);
    send(left, &letter).expect("there is room");
    let mut last = memory;
    let mut count = 0;
    while let Ok(copy) = copy(memory, first_rights::MEMORY) {
        last = copy;
        count += 1;
    }
    assert!(count > 60_000, "only {count} handles");
    let full = Err(Error::OUT_OF_MEMORY);
    assert_eq!(create_memory(PAGE), full);
    assert_eq!(give(last), full);
    assert_eq!(map(space, HERE, last, 0, PAGE, Rights::READ), Ok(()), "it is still here");
    // One goes, and another comes.
    close(memory).expect("it is open");
    give(last).expect("there is room for a thread");
    assert_eq!(close(last), Err(Error::BAD_HANDLE), "it was sent");
    let last = create_memory(PAGE).expect("there is room where it was");
    assert_eq!(create_memory(PAGE), full);

    // What goes to another program makes room for what comes.
    letter.write(b"1234", &[last]);
    assert_eq!(ask(client, &mut letter, soon()), Ok(()));
    assert_eq!((letter.bytes(), letter.handles().len()), (&b"4321"[..], 1));
    let last = letter.handles()[0];

    // For one, but not for two.
    assert_eq!(create_channel(), full.map(|handle: Handle| [handle; 2]));
    assert_eq!(receive(right, &mut letter, NOW), full.map(Some));
    close(last).expect("it is open");
    assert_eq!(create_channel(), full.map(|handle: Handle| [handle; 2]));
    assert_eq!(receive(right, &mut letter, NOW), full.map(Some));
    let last = create_event(0).expect("they have not taken it");
    assert_eq!(create_event(0), full);
    close_all([last, child]);
    assert_eq!(receive(right, &mut letter, NOW), Ok(None), "it was still in the channel");
    assert_eq!(letter.bytes(), b"both");
    close_all([letter.handles()[0], letter.handles()[1]]);
    let [last, _] = create_channel().expect("there is room for two");
    assert_eq!(create_channel(), full.map(|handle: Handle| [handle; 2]));

    // What is needed to answer also takes a place.
    system::waits::wait_for(ConditionKind::MESSAGE, answerer, soon()).expect("it asks");
    assert_eq!(receive(answerer, &mut letter, NOW), full.map(Some));
    close(last).expect("it is open");
    let reply = receive(answerer, &mut letter, NOW).expect("it was still in the channel");
    assert_eq!(create_event(0), full);
    kill(waiting).expect("it is a process");
    system::waits::wait_for(ConditionKind::CLOSED, reply.expect("it asks"), soon()).expect("it ends");
}

/// What two threads of the same program share.
static SHARED: AtomicU32 = AtomicU32::new(0);

extern "sysv64" fn second_thread(number: u64, given: u64) -> ! {
    let given = Handle(given as u32);
    // They have the same handles.
    assert_eq!(close(given), Ok(()));
    SHARED.store(number as u32, Ordering::Release);
    exit_thread()
}

/// Starts a thread in this program, with a new stack at `address`. It gets a handle to it.
pub fn start_second(
    process: Handle,
    space: Handle,
    address: u64,
    code: extern "sysv64" fn(u64, u64) -> !,
    number: u64,
) -> Handle {
    let stack = create_memory(STACK_SIZE).expect("there is memory");
    map(space, address, stack, 0, STACK_SIZE, RW).expect("nothing uses these addresses");
    let given = Some(stack);
    // As after a call, which is how a function finds it.
    let stack_end = address + STACK_SIZE - 8;
    let start =
        Start { code: code as *const () as u64, stack: stack_end, number, given, is_background: false };
    // SAFETY: the function never returns, and the stack is only for it.
    unsafe { start_thread(process, start) }.expect("it is right")
}

fn check_threads(process: Handle, space: Handle) {
    for number in 1..20 {
        let thread = start_second(process, space, THERE, second_thread, number);
        assert_eq!(wait_for(thread), Status::ENDED);
        assert_eq!(SHARED.load(Ordering::Acquire), number as u32);
        close(thread).expect("it is open");
        // SAFETY: the thread that used it has ended.
        unsafe { unmap(space, THERE, STACK_SIZE) }.expect("it is there");
    }
    assert_eq!(status(process), Ok(Status::NOT_ENDED), "there is one left");
}

extern "sysv64" fn use_removed(_: u64, _: u64) -> ! {
    loop {
        // If it was removed before this, it cannot be there after it.
        let is_removed = SHARED.load(Ordering::Acquire) == 2;
        write(REMOVED, 1);
        if is_removed {
            exit(1);
        }
        SHARED.compare_exchange(0, 1, Ordering::Release, Ordering::Relaxed).ok();
    }
}

pub fn remove_while_in_use(process: Handle, space: Handle) {
    let memory = create_memory(PAGE).expect("there is memory");
    map(space, REMOVED, memory, 0, PAGE, RW).expect("nothing uses these addresses");
    start_second(process, space, THERE, use_removed, 0);
    while SHARED.load(Ordering::Acquire) == 0 {
        spin_loop();
    }
    // SAFETY: not safe by design, the other thread must notice.
    unsafe { unmap(space, REMOVED, PAGE) }.expect("it is there");
    SHARED.store(2, Ordering::Release);
    loop {
        spin_loop();
    }
}

/// Until there is nothing left, of each thing.
pub fn hoard(space: Handle, count: u64) {
    // SAFETY: the kernel has put it there, for all of them, and it stays.
    let hoarders = unsafe { &*(HOARDERS as *const AtomicU64) };
    let mut total = 0;
    let memory = create_memory(8 * PAGE).expect("there is memory");
    map(space, HERE, memory, 0, 8 * PAGE, RW).expect("nothing uses these addresses");
    // Later there may be nothing for those that start late.
    hoarders.fetch_add(1, Ordering::Relaxed);
    while hoarders.load(Ordering::Relaxed) < count {
        spin_loop();
    }
    let mut size = 256 << 20;
    while size >= PAGE {
        match create_memory(size) {
            Ok(_) => total += size,
            Err(error) => {
                assert_eq!(error, Error::OUT_OF_MEMORY);
                size /= 2;
            }
        }
    }
    // Others may have left a little meanwhile.
    for create in [create_space, || create_memory(PAGE)] {
        while create().is_ok() {}
        assert_eq!(create(), Err(Error::OUT_OF_MEMORY));
    }
    while create_process(space).is_ok() {}
    // What could give some back still works.
    for (address, size) in [(HERE, PAGE), (HERE + 7 * PAGE, PAGE), (HERE + 3 * PAGE, PAGE), (HERE, 8 * PAGE)]
    {
        // SAFETY: nothing is using it.
        assert_eq!(unsafe { unmap(space, address, size) }, Ok(()));
    }
    assert_eq!(close(memory), Ok(()));
    log!("self-test: a program has {} MiB, and cannot have more", total >> 20);
    hoarders.fetch_add(1, Ordering::Relaxed);
    // The kernel looks around meanwhile, and ends this.
    loop {
        spin_loop();
    }
}
