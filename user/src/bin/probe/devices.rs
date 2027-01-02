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

//! Drivers that work and drivers that fail, and what the devices do afterwards.
//!
//! They use two devices of QEMU: see [`crate::edu`] and [`drive_card`].

use core::arch::asm;
use core::hint::spin_loop;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{DEVICE, First, Given, MACHINE, Own, receive_own};
use system::devices::{self, Device, Identity, Which, look_at};
use system::messages::{create_channel, receive, send};
use system::names::Name;
use system::objects::*;
use system::programs::{Child, Limits, Starter};
use system::waits::*;
use system::{call, exit, log};

use crate::edu::{self, Edu};
use crate::failures::{ARCHIVE, PLACE, open_handles};
use crate::objects::{HERE, PAGE, RW, THERE, start_second};
use crate::team::{MS, sleep, soon};

/// Drives the device that it is given. The detail says how.
pub const DRIVES: u64 = CHILDREN + 25;

/// As it should be done.
const WELL: u64 = 0;
/// It asks for what the kernel should not give.
const BADLY: u64 = 1;
/// The device interrupts many more times than anybody wants.
const STORM: u64 = 2;
/// It finds the device in use.
const SECOND: u64 = 3;
/// It cannot do anything with a device that it does not drive.
const WITHOUT_PERMISSION: u64 = 4;
const CARD: u64 = 5;
/// The same, and then reads the table of its interrupts.
const LOOKS_AT_THE_TABLE: u64 = 6;
/// It leaves another program that sees the same memory, and sends it to its parent.
const LEAVES_ANOTHER: u64 = 7;
/// From here on, it ends while the device is writing in the memory of its parent, in one of [`WAYS`].
const FAILS_COPYING: u64 = 8;
/// It lets the device use the memory of its parent, and copies there when its parent says so.
const SHARES: u64 = FAILS_COPYING + WAYS.len() as u64;
/// It reads what the test of the kernel says that its device always needs.
const READS_WHAT_IT_NEEDS: u64 = SHARES + 1;
/// From here on, the device tries something that it cannot do, one of the [`MISTAKES`].
const MISTAKEN: u64 = READS_WHAT_IT_NEEDS + 1;
/// From here on, many threads do anything with it at once, without end. Each number is another way.
const AT_ONCE: u64 = MISTAKEN + MISTAKES.len() as u64;

/// How a driver ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Exits,
    Faults,
    /// Somebody ends it.
    IsKilled,
    /// The same, with all its group.
    GroupIsClosed,
}

const WAYS: [Way; 4] = [Way::Exits, Way::Faults, Way::IsKilled, Way::GroupIsClosed];

impl Way {
    fn position(self) -> u64 {
        WAYS.iter().position(|way| *way == self).expect("it is one of them") as u64
    }
}

/// What only an IOMMU can prevent.
#[derive(Clone, Copy, Debug)]
enum Mistake {
    WritesAnywhere,
    ReadsAnywhere,
    /// Where another device, with another driver, sees something.
    WritesWhereAnotherCan,
    WritesAfterTheLoan,
    WritesWhatItCanRead,
    /// It starts where it can.
    WritesTooMuch,
    /// Where nothing can be lent.
    WritesTooFar,
    /// With a number that nobody has any more. This one and the next one are of the network card: QEMU does not know
    /// who has sent an interrupt that is written as a copy.
    Interrupts,
    InterruptsAsAnother,
}

const MISTAKES: [Mistake; 9] = [
    Mistake::WritesAnywhere,
    Mistake::ReadsAnywhere,
    Mistake::WritesWhereAnotherCan,
    Mistake::WritesAfterTheLoan,
    Mistake::WritesWhatItCanRead,
    Mistake::WritesTooMuch,
    Mistake::WritesTooFar,
    Mistake::Interrupts,
    Mistake::InterruptsAsAnother,
];

const LIMITS: Limits = Limits { memory: 8 << 20, threads: 4 };
/// For those that do anything: what they create is of any size.
const WIDE_LIMITS: Limits = Limits { memory: 256 << 20, threads: 64 };
const MEMORY_OF_PARENT: Name = Name::new("memory");
const STARTED: Name = Name::new("started");

pub const CARD_MODEL: Which = Which::Model { vendor: 0x8086, model: 0x10c9 };

/// Addresses for the registers of the devices that are not an [`Edu`].
const REGISTERS: u64 = 0x5_1000_0000;

const PAGE_FAULT: Status = Status::failed(14);

struct Test<'a> {
    starter: Starter<'a>,
    space: Handle,
}

pub fn drive_them(detail: u64, first: First) {
    let starter = Starter::new(&first.own, ARCHIVE, PLACE).expect("the kernel gives it");
    let test = Test { starter, space: first.own.space };
    let edu = find(first.machine, edu::MODEL);
    if detail == 1 {
        // The computer does not go on after this one.
        test.fail_copying(&edu, Way::Faults);
        panic!("the device was still using the memory");
    }
    if detail == 3 {
        return (0..4).for_each(|seed| test.do_anything(&edu, seed));
    }
    if detail == 4 {
        return test.stop_mistakes(first.machine);
    }
    if detail == 6 {
        return test.lose(&edu);
    }
    if detail == 8 {
        assert_eq!(test.end_of(&edu, SECOND), Status::exited(Error::NO_PERMISSION.0 as u32));
        return log!("self-test: nobody can drive a device that others can imitate");
    }
    if detail == 7 {
        test.run(&edu, READS_WHAT_IT_NEEDS);
        return log!("self-test: the device reached what it always needs");
    }
    check_the_list(first.machine);
    let before = open_handles();
    test.run(&edu, WITHOUT_PERMISSION);
    test.run(&edu, WELL);
    test.run(&edu, BADLY);
    test.run(&edu, STORM);
    test.only_one(&edu);
    test.outlive(&edu);
    for way in WAYS {
        test.stop_in_time(&edu, way);
    }
    log!("self-test: no device wrote anything after its driver ended");
    let card = find(first.machine, CARD_MODEL);
    for _ in 0..2 {
        test.run(&card, CARD);
    }
    // Only if the IOMMU knows who sends each interrupt.
    let end = test.end_of(&card, LOOKS_AT_THE_TABLE);
    assert!(end == PAGE_FAULT || end == Status::exited(0));
    log!("self-test: a driver can look at the table of its interrupts: {}", end != PAGE_FAULT);
    test.run(&card, CARD);
    drop(card);
    // Nothing of what the others did has changed this one.
    test.run(&edu, WELL);
    drop(edu);
    assert_eq!(open_handles(), before - 1);
    log!("self-test: every driver had its device, and nothing else");
}

pub fn find(machine: Handle, which: Which) -> Owned {
    let mut all = all(machine);
    let is_it = |device: &Owned| which.includes(Identity::of(device.get()).expect("it can look at it"));
    all.find(is_it).expect("QEMU has it")
}

fn all(machine: Handle) -> impl Iterator<Item = Owned> {
    (0..).map_while(move |position| devices::find(machine, position).expect("it can look at them"))
}

fn check_the_list(machine: Handle) {
    let count = all(machine).count() as u64;
    let find = |handle: Handle, position: u64| {
        // SAFETY: nothing changes.
        unsafe { call(FIND_DEVICE, [handle.0.into(), position]) }.map(|device| Owned::new(to_handle(device)))
    };
    for position in [count, count + 1, 1 << 32, u64::MAX] {
        assert_eq!(find(machine, position).err(), Some(Error::BAD_ARGUMENT));
    }
    let weak = Owned::new(copy(machine, first_rights::MACHINE.without(Rights::CONTROL)).expect("it can"));
    assert_eq!(find(weak.get(), 0).err(), Some(Error::NO_PERMISSION));
    let device = find(machine, 0).expect("there is one");
    assert_eq!(find(device.get(), 0).err(), Some(Error::WRONG_OBJECT));
    assert_eq!(look_at(machine, 0), Err(Error::WRONG_OBJECT));
    assert!(look_at(device.get(), PAGE - 4).is_ok());
    for offset in [1, 2, PAGE - 1, PAGE, 1 << 16, 1 << 32, u64::MAX - 3] {
        assert_eq!(look_at(device.get(), offset), Err(Error::BAD_ARGUMENT), "{offset:#x}");
    }
    let blind = Owned::new(copy(device.get(), Rights::CONTROL).expect("it can"));
    assert_eq!(look_at(blind.get(), 0), Err(Error::NO_PERMISSION));
    let only_looks = Owned::new(copy(device.get(), Rights::READ).expect("it can"));
    assert_eq!(Device::drive(only_looks.get()).err(), Some(Error::NO_PERMISSION));
    log!("self-test: found {count} devices");
}

impl Test<'_> {
    fn start(&self, device: &Owned, what: u64, mut given: Given) -> Child {
        let limits = if what < AT_ONCE { LIMITS } else { WIDE_LIMITS };
        let device = copy(device.get(), first_rights::DEVICE).expect("it can be copied");
        given.add(DEVICE, Owned::new(device));
        let number = DRIVES | what << DETAIL_SHIFT;
        self.starter.start("probe", number, limits, given).expect("there is memory")
    }

    fn end_of(&self, device: &Owned, what: u64) -> Status {
        let child = self.start(device, what, Given::default());
        wait_until_it_ends(&child)
    }

    fn run(&self, device: &Owned, what: u64) {
        assert_eq!(self.end_of(device, what), Status::exited(0), "the driver {what}");
    }

    /// While a program drives a device, nobody else can.
    fn only_one(&self, device: &Owned) {
        let (given, _memory, started) = self.for_copying();
        let child = self.start(device, FAILS_COPYING + Way::IsKilled.position(), given);
        wait_for(ConditionKind::ACTIVE, started.get(), soon()).expect("it starts soon");
        assert_eq!(self.end_of(device, SECOND), Status::exited(Error::IN_USE.0 as u32));
        self.run(device, WITHOUT_PERMISSION);
        assert_eq!(status(child.process.get()), Ok(Status::NOT_ENDED));
        kill(child.process.get()).expect("it is there");
        wait_until_it_ends(&child);
    }

    /// Whatever its driver was doing, it can be stopped.
    fn do_anything(&self, device: &Owned, seed: u64) {
        let child = self.start(device, AT_ONCE + seed, Given::default());
        sleep(300 * MS);
        assert_eq!(status(child.process.get()), Ok(Status::NOT_ENDED));
        kill(child.process.get()).expect("it is there");
        assert_eq!(wait_until_it_ends(&child), Status::KILLED);
        self.run(device, WELL);
    }

    /// Whatever sees the registers of a device, it cannot use them after its driver has ended.
    fn outlive(&self, device: &Owned) {
        let child = self.start(device, LEAVES_ANOTHER, Given::default());
        assert_eq!(wait_until_it_ends(&child), Status::exited(0));
        let mut letter = Letter::EMPTY;
        receive(child.channel.get(), &mut letter, NOW).expect("it was sent before that");
        let &[process] = letter.handles() else { panic!("it sends another program") };
        let process = Owned::new(process);
        wait_for(ConditionKind::ENDED, process.get(), soon()).expect("it cannot go on");
        assert_eq!(status(process.get()), Ok(PAGE_FAULT));
    }

    /// Whoever starts a copy gives a sign, and then it ends in the way that the detail says.
    fn for_copying(&self) -> (Given, Owned, Owned) {
        let memory = Owned::new(create_memory(PAGE).expect("there is memory"));
        let started = Owned::new(create_event(0).expect("there is memory"));
        let mut given = Given::default();
        let copy = |handle: &Owned, rights| Owned::new(copy(handle.get(), rights).expect("it can be copied"));
        given.add(MEMORY_OF_PARENT, copy(&memory, first_rights::MEMORY));
        given.add(STARTED, copy(&started, first_rights::EVENT));
        (given, memory, started)
    }

    /// Whether the device was stopped before it had finished, and never wrote later.
    fn fail_copying(&self, device: &Owned, way: Way) -> bool {
        let (given, memory, started) = self.for_copying();
        map(self.space, HERE, memory.get(), 0, PAGE, RW).expect("nothing uses these addresses");
        fill(HERE, OLD);
        let Child { group, process, channel } = self.start(device, FAILS_COPYING + way.position(), given);
        wait_for(ConditionKind::ACTIVE, started.get(), soon()).expect("it starts soon");
        match way {
            Way::Exits | Way::Faults => (),
            Way::IsKilled => kill(process.get()).expect("it is there"),
            Way::GroupIsClosed => drop(group),
        }
        wait_for(ConditionKind::ENDED, process.get(), soon()).expect("it ends soon");
        let status = status(process.get()).expect("it allows it");
        let expected = match way {
            Way::Exits => Status::exited(0),
            Way::Faults => PAGE_FAULT,
            Way::IsKilled | Way::GroupIsClosed => Status::KILLED,
        };
        assert_eq!(status, expected);
        let has_finished = is_all(HERE, NEW);
        assert!(has_finished || is_all(HERE, OLD), "it only wrote a part");
        // The next one starts while the device could still be copying.
        self.run(device, WELL);
        sleep(2 * edu::COPY_TIME);
        assert!(is_all(HERE, if has_finished { NEW } else { OLD }), "it wrote after its driver ended");
        drop(channel);
        // SAFETY: nobody uses it any more.
        unsafe { unmap(self.space, HERE, PAGE) }.expect("it is there");
        !has_finished
    }

    /// A device that does not stop cannot write anywhere, but nobody can drive it any more.
    fn lose(&self, device: &Owned) {
        let (given, memory, started) = self.for_copying();
        map(self.space, HERE, memory.get(), 0, PAGE, RW).expect("nothing uses these addresses");
        fill(HERE, OLD);
        let child = self.start(device, FAILS_COPYING + Way::Faults.position(), given);
        wait_for(ConditionKind::ACTIVE, started.get(), soon()).expect("it starts soon");
        assert_eq!(wait_until_it_ends(&child), PAGE_FAULT);
        let has_finished = is_all(HERE, NEW);
        sleep(2 * edu::COPY_TIME);
        assert!(is_all(HERE, if has_finished { NEW } else { OLD }), "it wrote after its driver ended");
        assert_eq!(self.end_of(device, SECOND), Status::exited(Error::GONE.0 as u32));
        log!("self-test: the device that did not stop wrote nothing else");
    }

    /// Whatever a device tries with the memory of others, it cannot, and its driver ends.
    fn stop_mistakes(&self, machine: Handle) {
        let is_edu = |device: &Owned| edu::MODEL.includes(Identity::of(device.get()).expect("it can look"));
        let mut both = all(machine).filter(is_edu);
        let [another, edu] = [(); 2].map(|()| both.next().expect("QEMU has two"));
        let card = find(machine, CARD_MODEL);
        let (given, memory, event) = self.for_copying();
        map(self.space, HERE, memory.get(), 0, PAGE, RW).expect("nothing uses these addresses");
        fill(HERE, OLD);
        // The first interrupt in use is the one of this driver.
        let witness = self.start(&another, SHARES, given);
        let mut address = Letter::EMPTY;
        receive(witness.channel.get(), &mut address, soon()).expect("it says where the device sees it");
        self.run(&card, CARD);
        for (mistake, number) in MISTAKES.into_iter().zip(MISTAKEN..) {
            let (mut given, ..) = self.for_copying();
            let to_lend = copy(memory.get(), first_rights::MEMORY).expect("it can be copied");
            given.add(MEMORY_OF_PARENT, Owned::new(to_lend));
            let is_card = matches!(mistake, Mistake::Interrupts | Mistake::InterruptsAsAnother);
            let (device, well) = if is_card { (&card, CARD) } else { (&edu, WELL) };
            let child = self.start(device, number, given);
            send(child.channel.get(), &address).expect("it is there");
            assert_eq!(wait_until_it_ends(&child), Status::DEVICE_FAILED, "{mistake:?}");
            assert!(is_all(HERE, OLD), "{mistake:?}: it has written there");
            self.run(device, well);
        }
        signal(event.get()).expect("it can");
        assert_eq!(wait_until_it_ends(&witness), Status::exited(0), "its device was not the one that failed");
        assert!(is_all(HERE, NEW));
        // SAFETY: nobody uses it any more.
        unsafe { unmap(self.space, HERE, PAGE) }.expect("it is there");
        log!("self-test: no device did anything that it could not do");
    }

    /// If the computer is busy, the device can finish first, and that says nothing.
    fn stop_in_time(&self, device: &Owned, way: Way) {
        const MOST: usize = 20;
        let was_in_time = (0..MOST).any(|_| self.fail_copying(device, way));
        assert!(was_in_time, "{way:?}: the device always finished first");
    }
}

pub fn wait_until_it_ends(child: &Child) -> Status {
    wait_for(ConditionKind::ENDED, child.process.get(), soon()).expect("it ends soon");
    status(child.process.get()).expect("it allows it")
}

pub const OLD: u64 = 0x1111_2222_3333_4444;
pub const NEW: u64 = 0x5555_6666_7777_8888;

fn words(page: u64) -> impl Iterator<Item = &'static AtomicU64> {
    // SAFETY: there is a page there, for as long as anybody uses this.
    (page..page + PAGE).step_by(8).map(|address| unsafe { AtomicU64::from_ptr(address as *mut u64) })
}

/// Each word is another one.
pub fn fill(page: u64, value: u64) {
    words(page).zip(value..).for_each(|(word, value)| word.store(value, Ordering::Relaxed));
}

pub fn is_all(page: u64, value: u64) -> bool {
    words(page).zip(value..).all(|(word, value)| word.load(Ordering::Relaxed) == value)
}

/// What a child does.
pub fn drive(what: u64, channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    let device = own.find(DEVICE).expect("its parent gives it");
    assert_eq!(own.find(MACHINE), None);
    match what {
        WELL => drive_well(&own, device),
        BADLY => drive_badly(&own, device),
        STORM => be_in_a_storm(&own, device),
        SECOND => exit(Device::drive(device).err().map_or(0, |error| error.0 as u32)),
        WITHOUT_PERMISSION => ask_without_driving(device),
        CARD => drive_card(&own, device),
        LOOKS_AT_THE_TABLE => {
            let registers =
                Device::drive(device).expect("nobody else has it").registers(3, own.space, REGISTERS);
            registers.expect("the rest of it is for its driver").read(0);
        }
        LEAVES_ANOTHER => leave_another(&own, device, channel),
        SHARES => share(&own, device, channel),
        READS_WHAT_IT_NEEDS => {
            let edu = Edu::new(device, own.space).expect("nobody else has it");
            // SAFETY: the device can see it, even when this has ended, and nothing changes.
            unsafe {
                edu.copy(NEEDED_BY_DEVICE.start, false);
                edu.start_copy(NEEDED_BY_DEVICE.start, false);
            }
        }
        MISTAKEN..AT_ONCE => match MISTAKES[(what - MISTAKEN) as usize] {
            // The first one that the kernel gives.
            Mistake::InterruptsAsAnother => interrupt_as(&own, device, 48),
            // The last driver of this device used it, besides others.
            Mistake::Interrupts => interrupt_as(&own, device, 55),
            how => be_mistaken(&own, device, channel, how),
        },
        AT_ONCE.. => do_anything(&own, device, what - AT_ONCE),
        _ => fail_copying(&own, device, WAYS[(what - FAILS_COPYING) as usize]),
    }
}

/// Memory that this program shares with its device, at an address of its own.
struct Shared {
    space: Handle,
    place: u64,
    _memory: Owned,
    /// For the device.
    address: u64,
    _loan: Owned,
}

impl Shared {
    fn new(own: &Own, device: &Device, place: u64) -> Self {
        let memory = Owned::new(create_memory(PAGE).expect("there is memory"));
        map(own.space, place, memory.get(), 0, PAGE, RW).expect("nothing uses these addresses");
        let mut address = [0];
        // SAFETY: everything there is atomic.
        let loan = unsafe { device.lend(memory.get(), 0, RW, &mut address) }.expect("it can");
        assert!(address[0] != 0 && address[0].is_multiple_of(PAGE));
        Self { space: own.space, place, _memory: memory, address: address[0], _loan: loan }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: nobody uses it any more.
        unsafe { unmap(self.space, self.place, PAGE) }.expect("it is there");
    }
}

fn drive_well(own: &Own, device: Handle) {
    let edu = Edu::new(device, own.space).expect("nobody else has it");
    assert!(edu.is_alive());
    for (number, factorial) in [(5, 120), (10, 3_628_800), (12, 479_001_600)] {
        assert_eq!(edu.factorial(number), factorial);
    }
    let [from, to] = [HERE, THERE].map(|place| Shared::new(own, &edu.device, place));
    for value in [NEW, OLD] {
        fill(from.place, value);
        fill(to.place, 0);
        // SAFETY: both are lent to it.
        unsafe {
            edu.copy(from.address, false);
            edu.copy(to.address, true);
        }
        assert!(is_all(to.place, value), "something else has arrived");
    }
    keep_what_is_lent(own, &edu);
    // Nobody hears it now.
    let Edu { device, registers, interrupt } = edu;
    drop(interrupt);
    // SAFETY: at most, it interrupts.
    unsafe { registers.write(edu::RAISE, 1) };
    let interrupt = device.listen(0).expect("nobody listens to it now");
    let edu = Edu { device, registers, interrupt };
    edu.acknowledge();
    edu.raise(2);
    edu.wait_until(2);
}

/// The device sees each page where the kernel says, whatever the place in the memory.
fn lend_a_part(own: &Own, edu: &Edu) {
    const MANY: u64 = 5;
    let memory = Owned::new(create_memory(MANY * PAGE).expect("there is memory"));
    let place = HERE + (1 << 20);
    map(own.space, place, memory.get(), 0, MANY * PAGE, RW).expect("nothing uses these addresses");
    let pages = || (0..MANY).map(|page| (place + page * PAGE, NEW ^ page << 32));
    pages().for_each(|(page, value)| fill(page, value));
    // All but the first one, and later only the last one.
    let mut addresses = [0; MANY as usize - 1];
    let [last_again] = &mut [0];
    // SAFETY: everything there is atomic.
    let loans = unsafe {
        let all = edu.device.lend(memory.get(), PAGE, RW, &mut addresses).expect("it can");
        let one = edu.device.lend(memory.get(), (MANY - 1) * PAGE, RW, core::slice::from_mut(last_again));
        (all, one.expect("it can"))
    };
    for index in 1..MANY as usize - 1 {
        // SAFETY: both are lent to it.
        unsafe {
            edu.copy(addresses[index], false);
            edu.copy(addresses[index - 1], true);
        }
    }
    // SAFETY: as above.
    unsafe {
        edu.copy(addresses[0], false);
        edu.copy(*last_again, true);
    }
    let values: [u64; MANY as usize] = [0, 2, 3, 4, 2].map(|page| NEW ^ page << 32);
    for ((page, _), value) in pages().zip(values) {
        assert!(is_all(page, value), "the page at {page:#x} has something else");
    }
    drop(loans);
    // SAFETY: nobody uses it any more.
    unsafe { unmap(own.space, place, MANY * PAGE) }.expect("it is there");
}

/// The device can write in a memory that nobody else has, and that is not of anybody else yet.
fn keep_what_is_lent(own: &Own, edu: &Edu) {
    const MANY: u64 = 64;
    let memory = Owned::new(create_memory(PAGE).expect("there is memory"));
    let mut address = [0];
    // SAFETY: nobody is going to look at it.
    let loan = unsafe { edu.device.lend(memory.get(), 0, Rights::WRITE, &mut address) }.expect("it can");
    drop(memory);
    let others = Owned::new(create_memory(MANY * PAGE).expect("there is memory"));
    let place = HERE + (1 << 20);
    map(own.space, place, others.get(), 0, MANY * PAGE, RW).expect("nothing uses these addresses");
    // SAFETY: it is lent to it.
    unsafe { edu.copy(address[0], true) };
    let pages = (0..MANY).map(|page| place + page * PAGE);
    let is_clean = pages.flat_map(words).all(|word| word.load(Ordering::Relaxed) == 0);
    assert!(is_clean, "what is lent was given to somebody else");
    drop(loan);
    // SAFETY: nobody uses it any more.
    unsafe { unmap(own.space, place, MANY * PAGE) }.expect("it is there");
}

fn drive_badly(own: &Own, device: Handle) {
    let edu = Edu::new(device, own.space).expect("nobody else has it");
    let space = own.space;
    assert_eq!(Device::drive(device).err(), Some(Error::IN_USE), "once is enough");
    let listen = |number| edu.device.listen(number).err();
    assert_eq!(listen(0), Some(Error::IN_USE));
    for number in [1, MAX_INTERRUPTS - 1, MAX_INTERRUPTS, 1 << 32, u64::MAX] {
        assert_eq!(listen(number), Some(Error::BAD_ARGUMENT), "{number:#x}");
    }
    for zone in [1, 5, 6, u32::MAX] {
        assert_eq!(edu.device.registers(zone, space, REGISTERS).err(), Some(Error::BAD_ARGUMENT), "{zone}");
    }

    // Nobody else can have what comes from the device.
    let (registers, size) = registers_of(device, 0);
    assert_eq!(size, 1 << 20);
    let [channel, _other] = create_channel().expect("there is memory").map(Owned::new);
    for handle in [registers.get(), edu.interrupt.get()] {
        assert_eq!(copy(handle, Rights::NONE), Err(Error::NO_PERMISSION));
        let mut letter = Letter::EMPTY;
        letter.write(&[], &[handle]);
        assert_eq!(send(channel.get(), &letter), Err(Error::NO_PERMISSION));
    }
    let another = Owned::new(create_space().expect("there is memory"));
    let put = |kind, space, access| map_as(kind, space, REGISTERS, registers.get(), 0, PAGE, access);
    assert_eq!(put(OMITTED, another.get(), RW), Err(Error::NO_PERMISSION));
    for kind in [0, COPIED, ZEROED] {
        assert_eq!(put(kind, space, RW), Err(Error::BAD_ARGUMENT), "{kind:#x}");
    }
    assert_eq!(put(OMITTED, space, Rights::READ.and(Rights::EXECUTE)), Err(Error::NO_PERMISSION));
    // Not even the kernel, for this program.
    assert_eq!(put(OMITTED, space, RW), Ok(()));
    let strange = |number, arguments: [u64; 3]| {
        // SAFETY: they must do nothing.
        unsafe { call(number, arguments) }
    };
    let (channel, event) = (channel.get().0.into(), Owned::new(create_event(0).expect("there is memory")));
    let condition = [on(ConditionKind::ACTIVE, event.get())];
    assert_eq!(strange(SEND, [channel, REGISTERS, 0]), Err(Error::BAD_ADDRESS));
    assert_eq!(strange(LOG, [0, REGISTERS, 4]), Err(Error::BAD_ADDRESS));
    assert_eq!(strange(WAKE, [REGISTERS, 1, 0]), Err(Error::BAD_ADDRESS));
    assert_eq!(wait_any(&condition, NOW), Err(Error::TIMED_OUT));

    let memory = Owned::new(create_memory(4 * PAGE).expect("there is memory"));
    let lend = |memory: Handle, offset: u64, size: u64, access: Rights, list: u64| {
        let arguments = [device.0.into(), memory.0.into(), offset, size, access.0.into(), list];
        // SAFETY: they must do nothing, or nobody uses that memory.
        unsafe { call(LEND, arguments) }.map(|loan| drop(Owned::new(to_handle(loan))))
    };
    let mut addresses = [0u64; 5];
    let list = addresses.as_mut_ptr() as u64;
    for (offset, size, access) in [
        (0, 0, RW),
        (0, 5 * PAGE, RW),
        (PAGE, 4 * PAGE, RW),
        (1, PAGE, RW),
        (0, PAGE - 1, RW),
        (u64::MAX - PAGE + 1, 2 * PAGE, RW),
        (0, PAGE, Rights::NONE),
        (0, PAGE, RW.and(Rights::EXECUTE)),
        (0, PAGE, RW.and(Rights::SEND)),
    ] {
        let result = lend(memory.get(), offset, size, access, list);
        assert_eq!(result, Err(Error::BAD_ARGUMENT), "{offset:#x} {size:#x} {access:?}");
    }
    let to_read = Owned::new(copy(memory.get(), Rights::READ).expect("there are fewer"));
    assert_eq!(lend(to_read.get(), 0, PAGE, RW, list), Err(Error::NO_PERMISSION));
    assert_eq!(lend(to_read.get(), 0, PAGE, Rights::READ, list), Ok(()));
    assert_eq!(lend(registers.get(), 0, PAGE, RW, list), Err(Error::BAD_ARGUMENT));
    assert_eq!(lend(event.get(), 0, PAGE, RW, list), Err(Error::WRONG_OBJECT));
    for list in [0, REGISTERS, STACK_END - 8, 1 << 47, 1 << 63, u64::MAX - 7] {
        assert_eq!(lend(memory.get(), 0, 2 * PAGE, RW, list), Err(Error::BAD_ADDRESS), "{list:#x}");
    }
    assert_eq!(lend(memory.get(), 0, 4 * PAGE, RW, list), Ok(()));
    // Each part has its own, in order, and the kernel does not write after them.
    let all = addresses;
    assert!(all[..4].iter().all(|address| *address != 0 && address.is_multiple_of(PAGE)) && all[4] == 0);
    assert!((0..4).all(|index| !all[..index].contains(&all[index])));
    // They can be used again.
    assert_eq!(lend(memory.get(), 0, 4 * PAGE, RW, list), Ok(()));
    assert_eq!(addresses, all);
    lend_a_part(own, &edu);

    // The copies of this program do not have them.
    let copy = Owned::new(clone_space(space).expect("there is memory"));
    let result = map(copy.get(), REGISTERS, memory.get(), 0, PAGE, RW);
    assert_eq!(result, Ok(()), "there must be nothing there");
    assert!(edu.is_alive(), "after all that");
    exit(0);
}

/// A zone, as the kernel gives it, and its size.
fn registers_of(device: Handle, zone: u64) -> (Owned, u64) {
    // SAFETY: nobody sees them yet.
    let value = unsafe { call(GET_REGISTERS, [device.0.into(), zone]) }.expect("it is its driver");
    (Owned::new(Handle(value as u32)), (value >> 32) * PAGE)
}

fn ask_without_driving(device: Handle) {
    let memory = Owned::new(create_memory(PAGE).expect("there is memory"));
    let mut address = [0u64];
    let list = address.as_mut_ptr() as u64;
    for (number, arguments) in [
        (GET_REGISTERS, [0, 0, 0, 0, 0]),
        (LISTEN, [0, 0, 0, 0, 0]),
        (LEND, [memory.get().0.into(), 0, PAGE, RW.0.into(), list]),
    ] {
        let [a, b, c, d, e] = arguments;
        // SAFETY: nobody uses that memory.
        let result = unsafe { call(number, [device.0.into(), a, b, c, d, e]) };
        assert_eq!(result, Err(Error::NO_PERMISSION), "call {number}");
    }
}

extern "sysv64" fn interrupt_for_ever(_: u64, _: u64) -> ! {
    loop {
        for register in [edu::RAISE, edu::ACKNOWLEDGE] {
            // SAFETY: the driver has put them there, and they only make it interrupt.
            unsafe { ((edu::PLACE + register) as *mut u32).write_volatile(1) };
        }
    }
}

fn do_anything(own: &Own, handle: Handle, seed: u64) {
    let edu = Edu::new(handle, own.space).expect("nobody else has it");
    // One of them will listen to it.
    drop(edu.interrupt);
    start_second(own.process, own.space, THERE, interrupt_for_ever, 0);
    // With an odd number, nobody ends the program from within.
    crate::random::call_at_once(2 * seed + 1, own.process, own.space, Some(handle));
}

static IS_READING: AtomicBool = AtomicBool::new(false);

extern "sysv64" fn read_for_ever(_: u64, _: u64) -> ! {
    loop {
        // SAFETY: the driver has put them there. Not safe by design afterwards: this must end.
        unsafe { (REGISTERS as *const u32).read_volatile() };
        IS_READING.store(true, Ordering::Release);
    }
}

fn leave_another(own: &Own, handle: Handle, channel: Handle) {
    let device = Device::drive(handle).expect("nobody else has it");
    device.registers(0, own.space, REGISTERS).expect("they are for its driver");
    let process = Owned::new(create_process(own.space).expect("there is memory"));
    start_second(process.get(), own.space, THERE, read_for_ever, 0);
    while !IS_READING.load(Ordering::Acquire) {
        spin_loop();
    }
    let mut letter = Letter::EMPTY;
    letter.write(&[], &[process.get()]);
    send(channel, &letter).expect("its parent waits for it");
    process.release();
}

/// Without anybody waiting, there can be as many interrupts as it wants. The test of the kernel counts those
/// that arrive.
fn be_in_a_storm(own: &Own, device: Handle) {
    const MANY: u32 = 20_000;
    let edu = Edu::new(device, own.space).expect("nobody else has it");
    let wait = |limit| wait_for(ConditionKind::ACTIVE, edu.interrupt.get(), limit);
    for _ in 0..3 {
        (0..MANY).for_each(|_| edu.raise(1));
        // Those that did not arrive are not forgotten.
        wait(soon()).expect("there were some");
        edu.acknowledge();
        // There can be one that was on its way, and then no more.
        let limit = soon();
        while wait(after(50 * MS)) != Err(Error::TIMED_OUT) {
            assert!(now() < limit, "nobody asks for anything");
        }
        edu.raise(4);
        edu.wait_until(4);
    }
    // Nor does it bother when nobody listens to it.
    drop(edu.interrupt);
    // SAFETY: nothing is waiting.
    (0..MANY).for_each(|_| unsafe { edu.registers.write(edu::RAISE, 1) });
}

fn fail_copying(own: &Own, device: Handle, way: Way) {
    let edu = Edu::new(device, own.space).expect("nobody else has it");
    let source = Shared::new(own, &edu.device, THERE);
    fill(THERE, NEW);
    let memory = own.find(MEMORY_OF_PARENT).expect("its parent gives it");
    let started = own.find(STARTED).expect("its parent gives it");
    let mut address = [0];
    // SAFETY: its parent knows it.
    let _loan = unsafe { edu.device.lend(memory, 0, RW, &mut address) }.expect("it can");
    // SAFETY: both are lent to it.
    unsafe {
        edu.copy(source.address, false);
        edu.start_copy(address[0], true);
    }
    signal(started).expect("it can");
    match way {
        Way::Exits => exit(0),
        // SAFETY: there never is anything there, so nothing changes and nothing continues after this.
        Way::Faults => unsafe { asm!("mov byte ptr [0], 1", "ud2", options(noreturn)) },
        Way::IsKilled | Way::GroupIsClosed => _ = wait_any(&[], NEVER),
    }
}

fn share(own: &Own, device: Handle, channel: Handle) {
    let edu = Edu::new(device, own.space).expect("nobody else has it");
    let memory = own.find(MEMORY_OF_PARENT).expect("its parent gives it");
    let mut address = [0u64];
    // SAFETY: its parent knows it.
    let _loan = unsafe { edu.device.lend(memory, 0, RW, &mut address) }.expect("it can");
    let mut letter = Letter::EMPTY;
    letter.write(&address[0].to_le_bytes(), &[]);
    send(channel, &letter).expect("its parent waits for it");
    let is_time = own.find(STARTED).expect("its parent gives it");
    wait_for(ConditionKind::ACTIVE, is_time, NEVER).expect("its parent says so");
    let source = Shared::new(own, &edu.device, THERE);
    fill(THERE, NEW);
    // SAFETY: both are lent to it.
    unsafe {
        edu.copy(source.address, false);
        edu.copy(address[0], true);
    }
}

fn be_mistaken(own: &Own, device: Handle, channel: Handle, how: Mistake) -> ! {
    /// Anywhere in the RAM that any computer has.
    const SOMEWHERE: u64 = 64 << 20;
    const VERY_FAR: u64 = 1 << 56;

    let mut letter = Letter::EMPTY;
    receive(channel, &mut letter, soon()).expect("its parent sends it");
    let of_another = u64::from_le_bytes(letter.bytes().try_into().expect("it is an address"));
    let edu = Edu::new(device, own.space).expect("nobody else has it");
    let source = Shared::new(own, &edu.device, THERE);
    fill(THERE, NEW);
    // SAFETY: it is lent to it.
    unsafe { edu.copy(source.address, false) };
    let too_much = source.address + PAGE / 2;
    // Each device has addresses of its own, so the one of the other could be this one.
    let _source = matches!(how, Mistake::WritesTooMuch).then_some(source);
    let memory = own.find(MEMORY_OF_PARENT).expect("its parent gives it");
    let lend = |access| {
        let mut address = [0];
        // SAFETY: its parent knows it.
        let loan = unsafe { edu.device.lend(memory, 0, access, &mut address) }.expect("it can");
        (loan, address[0])
    };
    let mut loan = None;
    let address = match how {
        Mistake::WritesAnywhere | Mistake::ReadsAnywhere => SOMEWHERE,
        Mistake::WritesWhereAnotherCan => of_another,
        Mistake::WritesAfterTheLoan => lend(RW).1,
        Mistake::WritesWhatItCanRead => loan.insert(lend(Rights::READ)).1,
        Mistake::WritesTooMuch => too_much,
        Mistake::WritesTooFar => VERY_FAR,
        Mistake::Interrupts | Mistake::InterruptsAsAnother => unreachable!("that is not for this device"),
    };
    // SAFETY: the IOMMU prevents it, or the test fails.
    unsafe { edu.start_copy(address, !matches!(how, Mistake::ReadsAnywhere)) };
    wait_for_the_end()
}

fn wait_for_the_end() -> ! {
    loop {
        _ = wait_any(&[], NEVER);
    }
}

// The network card of Intel (82576, `igb` in QEMU 8.2), only to interrupt: `E1000_GPIE`, `E1000_EICS`,
// `E1000_EIMS` and `E1000_EICR` in its `hw/net/igb_regs.h`. A driver can ask for any of its interrupts.
const MODE: u64 = 0x1514;
const ONE_FOR_EACH: u32 = 1 << 4;
const ASK: u64 = 0x1520;
const ALLOWED: u64 = 0x1524;
const CAUSES: u64 = 0x1580;

/// Changes the table of its interrupts, to send another one.
fn interrupt_as(own: &Own, handle: Handle, number: u32) -> ! {
    let device = Device::drive(handle).expect("nobody else has it");
    let _interrupt = device.listen(0).expect("nobody else does");
    let registers = device.registers(0, own.space, REGISTERS).expect("they are for its driver");
    let table = device.registers(3, own.space, REGISTERS + (1 << 30)).expect("they are for its driver");
    // How a device asks an IOMMU for an interrupt (VT-d 5.1.2.2). The table is at the beginning, and each entry
    // starts with the message, as the kernel writes it.
    let entry = [0xfee0_0010 | number << 5, 0, 0, 0];
    // SAFETY: the IOMMU prevents it, or the test fails.
    unsafe {
        (0..).step_by(4).zip(entry).for_each(|(offset, value)| table.write(offset, value));
        registers.write(MODE, ONE_FOR_EACH);
        registers.write(ALLOWED, 1);
        registers.write(ASK, 1);
    }
    wait_for_the_end()
}

fn drive_card(own: &Own, handle: Handle) {
    const COUNT: u64 = 10;

    let device = Device::drive(handle).expect("nobody else has it");
    let registers = device.registers(0, own.space, REGISTERS).expect("they are for its driver");
    // The last driver changed it.
    assert_eq!((registers.read(MODE), registers.read(ALLOWED)), (0, 0), "it is not as new");
    let (table, size) = registers_of(handle, 3);
    assert_eq!(size, 4 * PAGE);
    drop(table);
    let all: [Owned; COUNT as usize] =
        core::array::from_fn(|number| device.listen(number as u64).expect("nobody else does"));
    assert_eq!(device.listen(COUNT).err(), Some(Error::BAD_ARGUMENT));
    assert_eq!(device.listen(3).err(), Some(Error::IN_USE));
    let write = |offset, value| {
        // SAFETY: it only interrupts.
        unsafe { registers.write(offset, value) }
    };
    write(MODE, ONE_FOR_EACH);
    write(ALLOWED, (1 << COUNT) - 1);
    let on_each = all.each_ref().map(|line| on(ConditionKind::ACTIVE, line.get()));
    for round in 0..3 * COUNT {
        let number = round * 7 % COUNT;
        assert_eq!(wait_any(&on_each, NOW), Err(Error::TIMED_OUT));
        write(ASK, 1 << number);
        assert_eq!(wait_any(&on_each, soon()), Ok(number as usize));
        write(CAUSES, 1 << number);
    }
    drop(all);
    log!("self-test: each of {COUNT} interrupts was for whoever waited for it");
}
