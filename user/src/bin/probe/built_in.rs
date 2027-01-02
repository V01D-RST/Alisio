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

//! The screen and the keyboard controller, as the kernel gives them to a program.

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{DEVICE, First, Given, Own, receive_own};
use system::devices::{Device, Identity, Registers, Which, look_at};
use system::objects::*;
use system::programs::{Child, Limits, Starter};
use system::waits::*;
use system::{call, log};

use crate::devices::{find, wait_until_it_ends};
use crate::failures::{ARCHIVE, PLACE};
use crate::objects::{PAGE, RW};
use crate::team::{MS, soon};

/// Drives one of them. The detail says how.
pub const DRIVES_BUILT_IN: u64 = CHILDREN + 30;

const DRAWS: u64 = 0;
/// It draws, and then ends as if it was wrong.
const DRAWS_AND_FAILS: u64 = 1;
/// It counts the keys that somebody types.
const READS_KEYS: u64 = 2;
/// It finds the device in use.
const SECOND: u64 = 3;
const DRAWS_FOR_EVER: u64 = 4;

const SCREEN: Which = Which::Model { vendor: built_in::VENDOR, model: built_in::SCREEN };
const KEYBOARD: Which = Which::Model { vendor: built_in::VENDOR, model: built_in::KEYBOARD };

/// Addresses for the screen.
const PLACE_OF_COLORS: u64 = 0x5_2000_0000;
const COLOR: u32 = 0x12_3456;

const LIMITS: Limits = Limits { memory: 8 << 20, threads: 4 };

/// Starts whoever drives a device in some way.
fn starter(first: &First) -> impl Fn(&Owned, u64) -> Child {
    let starter = Starter::new(&first.own, ARCHIVE, PLACE).expect("the kernel gives it");
    move |device, what| {
        let mut given = Given::default();
        given.add(DEVICE, Owned::new(copy(device.get(), first_rights::DEVICE).expect("it can be copied")));
        let number = DRIVES_BUILT_IN | what << DETAIL_SHIFT;
        starter.start("probe", number, LIMITS, given).expect("there is memory")
    }
}

/// Somebody has to make it fail.
pub fn draw_until_the_kernel_fails(first: First) {
    let child = starter(&first)(&find(first.machine, SCREEN), DRAWS_FOR_EVER);
    wait_for(ConditionKind::MESSAGE, child.channel.get(), soon()).expect("it starts soon");
    log!("self-test: waiting for the hardware");
    panic!("it ended with {:?}", wait_until_it_ends(&child));
}

pub fn drive_them(first: First) {
    let start = starter(&first);
    let screen = find(first.machine, SCREEN);
    let says = |offset| look_at(screen.get(), offset).expect("it can look at it");
    let [width, height, stride] = [built_in::WIDTH, built_in::HEIGHT, built_in::STRIDE].map(says);
    assert_eq!(Identity::of(screen.get()).expect("it can look at it").class, 0xff_0000);
    for (what, end) in
        [(DRAWS, Status::exited(0)), (DRAWS_AND_FAILS, Status::failed(6)), (DRAWS, Status::exited(0))]
    {
        assert_eq!(wait_until_it_ends(&start(&screen, what)), end);
    }
    log!("self-test: a program had the screen, of {width}x{height} and {stride}");

    let keyboard = find(first.machine, KEYBOARD);
    for number in 1..=2 {
        let reader = start(&keyboard, READS_KEYS);
        // Whoever types waits for this.
        wait_for(ConditionKind::MESSAGE, reader.channel.get(), soon()).expect("it starts soon");
        assert_eq!(wait_until_it_ends(&start(&keyboard, SECOND)), Status::exited(Error::IN_USE.0 as u32));
        log!("self-test: waiting for keys, {number}");
        assert_eq!(wait_until_it_ends(&reader), Status::exited(0));
    }
    log!("self-test: the screen and the keyboard only did what their drivers can ask for");
}

pub fn drive(what: u64, channel: Handle) {
    let own = receive_own(channel).expect("its parent gives it");
    let handle = own.find(DEVICE).expect("its parent gives it");
    if what == SECOND {
        let error = Device::drive(handle).expect_err("somebody else has it");
        // It has the same rights as the driver, but it is not the driver.
        ask(handle, Error::NO_PERMISSION);
        for (number, value) in [(READ_PORT, 0), (WRITE_PORT, 0xae), (LISTEN, 0)] {
            // SAFETY: it must do nothing.
            let result = unsafe { call(number, [handle.0.into(), built_in::DATA, value]) };
            assert_eq!(result, Err(Error::NO_PERMISSION), "call {number}");
        }
        system::exit(error.0 as u32);
    }
    ask(handle, Error::NO_PERMISSION);
    let device = Device::drive(handle).expect("nobody else has it");
    match what {
        DRAWS => draw(&own, handle, &device),
        DRAWS_AND_FAILS => {
            draw(&own, handle, &device);
            // SAFETY: this ends the program.
            unsafe { core::arch::asm!("ud2") };
        }
        DRAWS_FOR_EVER => {
            let colors = Colors::new(&own, handle, &device);
            system::messages::send(channel, &Letter::EMPTY).expect("its parent waits for it");
            loop {
                colors.fill(COLOR);
            }
        }
        READS_KEYS => read_keys(&own, handle, &device, channel),
        _ => panic!("nobody knows how to do {what}"),
    }
}

/// None of these can be done with either of them.
fn ask(device: Handle, expected: Error) {
    let memory = Owned::new(create_memory(PAGE).expect("there is memory"));
    let mut address = [0u64];
    let list = address.as_mut_ptr() as u64;
    for (number, arguments) in [
        (GET_REGISTERS, [1, 0, 0, 0, 0]),
        (GET_REGISTERS, [u64::MAX, 0, 0, 0, 0]),
        (LISTEN, [1, 0, 0, 0, 0]),
        (LEND, [memory.get().0.into(), 0, PAGE, RW.0.into(), list]),
        (READ_PORT, [2, 0, 0, 0, 0]),
        (WRITE_PORT, [2, 0, 0, 0, 0]),
    ] {
        let [a, b, c, d, e] = arguments;
        // SAFETY: nobody uses that memory.
        let result = unsafe { call(number, [device.0.into(), a, b, c, d, e]) };
        assert_eq!(result, Err(expected), "call {number}");
    }
}

/// All of it, for a program that drives it.
struct Colors {
    registers: Registers,
    count: u64,
}

impl Colors {
    fn new(own: &Own, handle: Handle, screen: &Device) -> Self {
        let says = |offset| u64::from(look_at(handle, offset).expect("it can look at it"));
        let [height, stride] = [built_in::HEIGHT, built_in::STRIDE].map(says);
        let registers =
            screen.registers(0, own.space, PLACE_OF_COLORS).expect("nothing uses these addresses");
        Self { registers, count: height * stride }
    }

    fn fill(&self, color: u32) {
        for index in 0..self.count {
            // SAFETY: they are only colors.
            unsafe { self.registers.write(4 * index, color) };
        }
    }

    /// Looks at some of them.
    fn are_all(&self, color: u32) -> bool {
        let some = (0..self.count).step_by(self.count as usize / 1000);
        some.into_iter().all(|index| self.registers.read(4 * index) == color)
    }
}

fn draw(own: &Own, handle: Handle, screen: &Device) {
    ask(handle, Error::BAD_ARGUMENT);
    assert_eq!(screen.read_port(built_in::DATA), Err(Error::BAD_ARGUMENT));
    assert_eq!(screen.listen(0).err(), Some(Error::BAD_ARGUMENT));
    let colors = Colors::new(own, handle, screen);
    colors.fill(COLOR);
    // The kernel does not draw this, not even at the end, where it would have to move all the rest.
    for line in 0..100 {
        log!("while a program draws, {line}");
    }
    assert!(colors.are_all(COLOR), "somebody else has drawn");
}

/// What comes from the keyboard, if there is something.
fn read(keyboard: &Device) -> Option<u8> {
    const HAS_SOMETHING: u8 = 1 << 0;
    let status = keyboard.read_port(built_in::COMMAND).expect("it is its driver");
    (status & HAS_SOMETHING != 0).then(|| keyboard.read_port(built_in::DATA).expect("it is its driver"))
}

fn read_keys(own: &Own, handle: Handle, keyboard: &Device, channel: Handle) {
    ask(handle, Error::BAD_ARGUMENT);
    assert_eq!(keyboard.registers(0, own.space, PLACE_OF_COLORS).err(), Some(Error::BAD_ARGUMENT));
    // It would restart the computer, or hide a part of the memory.
    for command in [0xfe, 0xd1, 0xf0, 0xa5] {
        assert_eq!(keyboard.write_port(built_in::COMMAND, command), Err(Error::NO_PERMISSION));
    }
    // SAFETY: it must do nothing.
    let too_much = unsafe { call(WRITE_PORT, [handle.0.into(), built_in::DATA, 0x100]) };
    assert_eq!(too_much, Err(Error::BAD_ARGUMENT));

    // What the firmware left on is enough for this, and the emulator is always ready.
    let write = |port, value| keyboard.write_port(port, value).expect("it is its driver");
    let interrupt = keyboard.listen(0).expect("nobody else has it");
    assert_eq!(keyboard.listen(0).err(), Some(Error::IN_USE));
    /// The codes of the first PCs, with an interrupt for the keyboard and without the mouse.
    const SETTINGS: u8 = 0x61;
    write(built_in::COMMAND, 0x60);
    write(built_in::DATA, SETTINGS);
    while read(keyboard).is_some() {}
    system::messages::send(channel, &Letter::EMPTY).expect("its parent waits for it");

    // Twenty times: a key goes down and up. Nobody looks if nothing interrupts.
    const A: u8 = 0x1e;
    const UP: u8 = 0x80;
    let mut count = 0;
    let mut wakes = 0;
    while count < 40 {
        while let Some(code) = read(keyboard) {
            assert_eq!(code, if count % 2 == 0 { A } else { A | UP }, "after {count}");
            count += 1;
        }
        if count < 40 {
            wait_for(ConditionKind::ACTIVE, interrupt.get(), now() + 5000 * MS).expect("it interrupts");
            wakes += 1;
        }
    }
    assert!(wakes >= 2, "it only woke up {wakes} times");
}
