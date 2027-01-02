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

//! The device that QEMU has to learn how to write drivers (docs/specs/edu.rst in QEMU 8.2). It calculates
//! factorials, copies up to 4 KiB between the RAM and a buffer of its own, and interrupts.

use alisio_abi::program::*;
use system::devices::{Device, Registers, Which};
use system::objects::*;
use system::waits::*;

use crate::objects::PAGE;
use crate::team::{MS, soon};

pub const MODEL: Which = Which::Model { vendor: 0x1234, model: 0x11e8 };

const IDENTITY: u64 = 0x00;
const OPPOSITE: u64 = 0x04;
const FACTORIAL: u64 = 0x08;
const STATUS: u64 = 0x20;
const CAUSES: u64 = 0x24;
pub const RAISE: u64 = 0x60;
pub const ACKNOWLEDGE: u64 = 0x64;
const SOURCE: u64 = 0x80;
const DESTINATION: u64 = 0x88;
const COUNT: u64 = 0x90;
const COMMAND: u64 = 0x98;

const IS_CALCULATING: u32 = 0x01;
/// It interrupts when it has the factorial.
const TELL: u32 = 0x80;
/// A copy of memory: it is going on, it goes to the RAM, and the device interrupts at the end.
const COPY: u32 = 0x01;
const TO_RAM: u32 = 0x02;
const COPY_TELLS: u32 = 0x04;
const COPIED: u32 = 0x100;
const CALCULATED: u32 = 0x01;

/// What it takes for a copy, whatever its size.
pub const COPY_TIME: u64 = 100 * MS;
/// Where its own buffer is, for it.
const BUFFER: u64 = 0x4_0000;

/// Addresses for its registers.
pub const PLACE: u64 = 0x5_0000_0000;

/// One of them, working.
pub struct Edu {
    pub device: Device,
    pub registers: Registers,
    pub interrupt: Owned,
}

impl Edu {
    pub fn new(device: Handle, space: Handle) -> Result<Self, Error> {
        let device = Device::drive(device)?;
        let registers = device.registers(0, space, PLACE)?;
        assert_eq!(registers.read(IDENTITY), 0x0100_00ed);
        // Nothing can reset it, so it could still be copying what the last driver asked for, to memory that
        // now is of somebody else. It must not be able to until it has finished.
        let limit = soon();
        while registers.read(COMMAND) & COPY != 0 {
            assert!(now() < limit, "it does not finish");
        }
        // SAFETY: nothing interrupts without an order.
        unsafe {
            registers.write(STATUS, 0);
            registers.write(ACKNOWLEDGE, registers.read(CAUSES));
        }
        Ok(Self { registers, interrupt: device.listen(0)?, device })
    }

    /// Whether the device answers.
    pub fn is_alive(&self) -> bool {
        const VALUE: u32 = 0x1234_5678;
        // SAFETY: nothing else happens.
        unsafe { self.registers.write(OPPOSITE, VALUE) };
        self.registers.read(OPPOSITE) == !VALUE
    }

    /// Tells the device that this knows it, and gives what it was.
    pub fn acknowledge(&self) -> u32 {
        let causes = self.registers.read(CAUSES);
        // SAFETY: this only takes something away.
        unsafe { self.registers.write(ACKNOWLEDGE, causes) };
        causes
    }

    /// Makes it interrupt.
    pub fn raise(&self, cause: u32) {
        // SAFETY: at most, this program wakes up.
        unsafe { self.registers.write(RAISE, cause) };
    }

    /// Until it interrupts because of that.
    pub fn wait_until(&self, cause: u32) {
        while self.acknowledge() & cause == 0 {
            wait_for(ConditionKind::ACTIVE, self.interrupt.get(), soon()).expect("the device interrupts");
        }
    }

    pub fn factorial(&self, number: u32) -> u32 {
        // SAFETY: this only calculates.
        unsafe {
            self.registers.write(STATUS, TELL);
            self.registers.write(FACTORIAL, number);
        }
        self.wait_until(CALCULATED);
        assert_eq!(self.registers.read(STATUS) & IS_CALCULATING, 0);
        self.registers.read(FACTORIAL)
    }

    /// Starts a copy between its buffer and the page that it knows with that address, all of it.
    ///
    /// # Safety
    /// The page must be lent to it, or something must stop the device.
    pub unsafe fn start_copy(&self, address: u64, to_ram: bool) {
        let (from, to, direction) = if to_ram { (BUFFER, address, TO_RAM) } else { (address, BUFFER, 0) };
        // SAFETY: promised by the caller.
        unsafe {
            self.registers.write_long(SOURCE, from);
            self.registers.write_long(DESTINATION, to);
            self.registers.write_long(COUNT, PAGE);
            self.registers.write_long(COMMAND, (COPY | direction | COPY_TELLS).into());
        }
    }

    /// # Safety
    /// As in [`Self::start_copy`].
    pub unsafe fn copy(&self, address: u64, to_ram: bool) {
        // SAFETY: promised by the caller.
        unsafe { self.start_copy(address, to_ram) };
        self.wait_until_copied();
    }

    pub fn wait_until_copied(&self) {
        self.wait_until(COPIED);
    }
}
