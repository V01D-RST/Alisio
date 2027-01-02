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

//! Turning a device on for a driver, and stopping it whatever it is doing.

use super::{
    CAPABILITIES, COMMAND, COMMAND_MASTER, COMMAND_MEMORY, COMMAND_NO_LINE, COMMAND_PORTS, Config, Function,
    IDENTITY, PCI_EXPRESS, POWER_MANAGEMENT, ZONES, Zone,
};

/// How a device is after it was stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// As if the computer had just been turned on.
    Reset,
    /// It cannot be reset by itself. It does nothing outside, but has whatever its driver left in it.
    Quiet,
    /// It does not answer any more.
    Gone,
}

/// It could go on using the RAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StillActive;

/// What a reset takes away, of what the firmware chose.
struct Kept {
    header: [u32; 16],
    /// Where the capability is, and those of [`Control::ALL`] that it has.
    express: Option<(u16, [Option<u32>; Control::ALL.len()])>,
}

/// Of the PCI Express capability: a control register of the device or of its link. The upper half is a
/// status, where writing 0 changes nothing.
struct Control {
    offset: u16,
    /// The first version of the capability does not have it.
    is_new: bool,
    is_of_link: bool,
}

impl Control {
    const ALL: [Self; 4] = [
        Self { offset: DEVICE_CONTROL, is_new: false, is_of_link: false },
        Self { offset: 0x10, is_new: false, is_of_link: true },
        Self { offset: 0x28, is_new: true, is_of_link: false },
        Self { offset: 0x30, is_new: true, is_of_link: true },
    ];
}

const DEVICE_CAPABILITIES: u16 = 0x04;
const DEVICE_CONTROL: u16 = 0x08;

impl<C: Config> Function<C> {
    /// Leaves it ready for a driver: its registers can be used, but it cannot use the RAM nor interrupt
    /// until [`Self::let_act`]. `sleep` waits for that many milliseconds. `None` if it does not answer.
    pub fn turn_on(&self, sleep: impl Fn(u32)) -> Option<[Option<Zone>; ZONES]> {
        self.identity()?;
        self.wake_up(&sleep);
        let zones = self.measure_zones();
        self.turn_messages_off();
        self.set_command(COMMAND_MEMORY | COMMAND_NO_LINE, COMMAND_PORTS | COMMAND_MASTER);
        self.identity()?;
        Some(zones)
    }

    /// From here on, it can use the RAM and interrupt. For that, the bridges that lead to it also have to
    /// let it.
    pub fn let_act(&self, bridges: &[Self]) {
        for function in bridges.iter().chain([self]) {
            function.set_command(COMMAND_MEMORY | COMMAND_MASTER, 0);
        }
    }

    /// The firmware may have left it sleeping.
    fn wake_up(&self, sleep: &impl Fn(u32)) {
        const STATE: u32 = 0b11;
        const KEEPS_ALL: u32 = 1 << 3;
        /// What it can take to come back from the deepest state (Linux has the same in
        /// `PCI_PM_D3HOT_WAIT`).
        const TIME: u32 = 10;
        let Some(at) = self.find_capability(POWER_MANAGEMENT).map(|at| at + 4) else { return };
        let control = self.0.read(at) & 0xffff;
        if control & STATE == 0 {
            return;
        }
        let kept = self.keep();
        self.0.write(at, control & !STATE);
        sleep(TIME);
        if control & KEEPS_ALL == 0 {
            self.restore(&kept);
        }
    }

    /// The first part of [`Self::stop`]: from here on it cannot start anything else. What it had already
    /// sent has arrived.
    pub fn silence(&self) -> Result<(), StillActive> {
        self.set_command(0, COMMAND_MASTER);
        // The answer comes after all that the device had sent to the RAM before: they cannot overtake each
        // other (Transaction Ordering).
        let is_silent = self.command() & COMMAND_MASTER == 0;
        if is_silent || self.identity().is_none() { Ok(()) } else { Err(StillActive) }
    }

    /// After this it does not use the RAM nor interrupts, whatever it was doing, until it is turned on
    /// again. It can take some seconds. See [`Self::turn_on`] for `sleep`.
    pub fn stop(&self, sleep: impl Fn(u32)) -> Result<Left, StillActive> {
        const PENDING: u32 = 1 << 21;
        const CAN_RESET: u32 = 1 << 28;
        const RESET: u32 = 1 << 15;
        /// What the device can take to answer again, in milliseconds (Function Level Reset, 6.6.2).
        const TIME: u32 = 100;
        self.silence()?;
        let Some(identity) = self.identity() else { return Ok(Left::Gone) };
        let express = self.find_capability(PCI_EXPRESS);
        // It may be waiting for something that it asked for.
        let is_waiting = || express.is_some_and(|at| self.0.read(at + DEVICE_CONTROL) & PENDING != 0);
        wait_until(&sleep, 1000, || !is_waiting());
        let can_reset = |at: &u16| self.0.read(at + DEVICE_CAPABILITIES) & CAN_RESET != 0;
        let left = if let Some(at) = express.filter(can_reset) {
            let kept = self.keep();
            let control = self.0.read(at + DEVICE_CONTROL) & 0xffff;
            self.0.write(at + DEVICE_CONTROL, control | RESET);
            sleep(TIME);
            if !wait_until(&sleep, 5000, || self.identity() == Some(identity)) {
                return Ok(Left::Gone);
            }
            self.restore(&kept);
            Left::Reset
        } else {
            self.turn_messages_off();
            self.set_command(0, COMMAND_MEMORY | COMMAND_PORTS);
            Left::Quiet
        };
        match self.identity() {
            None => Ok(Left::Gone),
            Some(_) if is_waiting() => Err(StillActive),
            Some(_) => Ok(left),
        }
    }

    fn keep(&self) -> Kept {
        let express = self.find_capability(PCI_EXPRESS).map(|at| {
            /// Root Complex Integrated Endpoint, and Root Complex Event Collector.
            const WITHOUT_LINK: [u32; 2] = [9, 10];
            let (version, kind) = (self.0.read(at) >> 16 & 0xf, self.0.read(at) >> 20 & 0xf);
            let has_link = !WITHOUT_LINK.contains(&kind);
            let has =
                |control: &Control| (version >= 2 || !control.is_new) && (has_link || !control.is_of_link);
            let read = |control| has(&control).then(|| self.0.read(at + control.offset));
            (at, Control::ALL.map(read))
        });
        Kept { header: core::array::from_fn(|index| self.0.read(4 * index as u16)), express }
    }

    /// All as it was, but it does not answer at its addresses nor do anything outside.
    fn restore(&self, kept: &Kept) {
        if let Some((at, controls)) = kept.express {
            for (control, value) in Control::ALL.iter().zip(controls) {
                if let Some(value) = value {
                    self.0.write(at + control.offset, value & 0xffff);
                }
            }
        }
        const OFF: u32 = COMMAND_MASTER | COMMAND_MEMORY | COMMAND_PORTS;
        for (offset, value) in (0u16..).step_by(4).zip(kept.header) {
            match offset {
                COMMAND => self.0.write(COMMAND, value & 0xffff & !OFF),
                IDENTITY | CAPABILITIES => (),
                _ => self.0.write(offset, value),
            }
        }
    }
}

/// Waits for up to that many milliseconds, more or less. Returns whether what it waits for has come.
fn wait_until(sleep: &impl Fn(u32), limit: u32, has_come: impl Fn() -> bool) -> bool {
    let mut waited = 0;
    let mut pause = 1;
    while !has_come() {
        if waited >= limit {
            return false;
        }
        sleep(pause);
        waited += pause;
        pause = 2 * pause.min(100);
    }
    true
}
