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

//! Devices that are not on PCI Express: the screen that the firmware left, and the controller of the keyboard
//! that has been in PCs since the first ones.
//!
//! Neither of them can use the RAM, so there is nothing to stop. While nobody drives the screen, and when the
//! kernel fails, the kernel uses it.

use core::fmt;

use alisio_abi::boot::{Framebuffer, PAGE_SIZE};
use alisio_abi::program::{Error, built_in};
use alisio_arch::port::{CpuPorts, PortIo};
use alisio_kcore::acpi::{Input, InterruptControllers, Remapping};
use alisio_kcore::keyboard_controller::Port;

use crate::console::{self, println};
use crate::iommu::Sender;
use crate::space::Memory;

pub enum BuiltIn {
    /// The kernel has already found that it is usable.
    Screen(Framebuffer),
    Keyboard(Keyboard),
}

pub struct Keyboard {
    /// Where its interrupt arrives.
    pub input: Input,
    /// Who checks that interrupt, if anybody does.
    pub sender: Option<Sender>,
}

impl BuiltIn {
    /// All those of this computer, from what the firmware says.
    pub fn find(
        screen: Framebuffer,
        has_keyboard: bool,
        controllers: &InterruptControllers,
        table: Option<&Remapping>,
    ) -> impl Iterator<Item = Self> {
        /// In the first PCs, and in all the others.
        const KEYBOARD_LINE: u8 = 1;
        let screen = screen.is_usable().then_some(Self::Screen(screen));
        let input = controllers.input_of_line(KEYBOARD_LINE).filter(|_| has_keyboard);
        if has_keyboard && input.is_none() {
            println!("the keyboard cannot be used: its interrupt is not like that of the first PCs");
        }
        let keyboard = input.map(|input| {
            let sender = table.and_then(|table| Sender::of_controller(table, input.controller.id));
            Self::Keyboard(Keyboard { input, sender })
        });
        screen.into_iter().chain(keyboard)
    }

    /// As the configuration of a device on PCI Express, but only with what a program needs.
    pub fn read(&self, offset: u16) -> u32 {
        /// For what is of no other class (PCI Code and ID Assignment Specification, base class FFh).
        const CLASS: u32 = 0xff_0000;
        let identity = |model: u16| u32::from(model) << 16 | u32::from(built_in::VENDOR);
        match (self, u64::from(offset)) {
            (Self::Screen(_), 0) => identity(built_in::SCREEN),
            (Self::Keyboard(_), 0) => identity(built_in::KEYBOARD),
            (_, 8) => CLASS << 8,
            (Self::Screen(screen), built_in::WIDTH) => screen.width,
            (Self::Screen(screen), built_in::HEIGHT) => screen.height,
            (Self::Screen(screen), built_in::STRIDE) => screen.stride,
            (Self::Screen(screen), built_in::FORMAT) => screen.format.0,
            _ => 0,
        }
    }

    /// Somebody else has it from here on.
    pub fn turn_on(&self) {
        if let Self::Screen(_) = self {
            console::leave_screen();
        }
    }

    /// Its driver does not reach it any more.
    pub fn stop(&self) {
        if let Self::Screen(_) = self {
            console::take_screen_back();
        }
    }

    /// The current account pays for the list of the pages.
    pub fn registers(&self, zone: u64) -> Result<Memory, Error> {
        match (self, zone) {
            (Self::Screen(screen), 0) => {
                let pages = 0..screen.size_in_bytes().div_ceil(PAGE_SIZE);
                Memory::of_screen(pages.map(|page| Some(screen.addr + page * PAGE_SIZE)))
            }
            _ => Err(Error::BAD_ARGUMENT),
        }
    }

    /// Its ports are only of its driver, and nobody else is using them now.
    pub fn read_port(&self, port: u64) -> Result<u8, Error> {
        let port = self.port(port)?;
        // SAFETY: ring 0, and those of the keyboard are only used from here. Reading them has no effects on
        // anything else.
        Ok(unsafe { CpuPorts::new() }.read_u8(port.number()))
    }

    /// As [`Self::read_port`].
    pub fn write_port(&self, port: u64, value: u64) -> Result<(), Error> {
        let port = self.port(port)?;
        let value = u8::try_from(value).map_err(|_| Error::BAD_ARGUMENT)?;
        if !port.accepts(value) {
            return Err(Error::NO_PERMISSION);
        }
        // SAFETY: as above. What it accepts only changes the keyboard and the mouse.
        unsafe { CpuPorts::new() }.write_u8(port.number(), value);
        Ok(())
    }

    fn port(&self, index: u64) -> Result<Port, Error> {
        match self {
            Self::Keyboard(_) => Port::from_index(index).ok_or(Error::BAD_ARGUMENT),
            Self::Screen(_) => Err(Error::BAD_ARGUMENT),
        }
    }
}

impl fmt::Display for BuiltIn {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Screen(screen) => write!(f, "screen of {}x{}", screen.width, screen.height),
            Self::Keyboard(keyboard) => {
                write!(f, "keyboard controller, with interrupt {}", keyboard.input.number)
            }
        }
    }
}
