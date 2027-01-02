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

//! Takes the controller from whoever had it, and leaves it as if it had just been turned on (xHCI, section 4.2).

use core::fmt;

use super::blocks::Code;
use super::registers::*;

const MS: u64 = 1_000_000;

/// Why this program cannot go on with its controller. Another one could, from the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// It says something about itself that cannot be.
    Strange,
    /// It wants pages of another size.
    OtherPages,
    /// It cannot reach the memory that this program has.
    TooFar,
    /// It never does that.
    Stuck(&'static str),
    /// It says that something is wrong with it, or it is not there any more. This is its status.
    Broken(u32),
    /// A command that always works has ended like this.
    Refused(&'static str, Code),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Strange => write!(f, "it does not say how it is, or it cannot be like that"),
            Self::OtherPages => write!(f, "its pages do not have 4 KiB"),
            Self::TooFar => write!(f, "it cannot reach the memory of this program"),
            Self::Stuck(what) => write!(f, "it does not {what}"),
            Self::Broken(status) => write!(f, "it has failed: its status is {status:#x}"),
            Self::Refused(what, code) => write!(f, "it does not want to {what}: {code:?}"),
        }
    }
}

/// Until it is like that, or it is too late.
fn wait(
    machine: &impl Machine,
    time: u64,
    what: &'static str,
    is_it: impl Fn() -> bool,
) -> Result<(), Failure> {
    const REST: u64 = MS / 10;
    let limit = machine.now().saturating_add(time);
    while !is_it() {
        if machine.now() >= limit {
            return if is_it() { Ok(()) } else { Err(Failure::Stuck(what)) };
        }
        machine.rest(REST);
    }
    Ok(())
}

/// The manual gives it 16 ms (section 5.4.1).
const TIME_TO_STOP: u64 = 100 * MS;
/// The manual does not say. Nothing that works takes this long.
const TIME_TO_RESET: u64 = 5000 * MS;

/// After this, the controller does nothing until somebody tells it how to work. Before, it could be using
/// memory that now is of somebody else, so nobody can let it use the RAM yet.
pub fn stop(machine: &impl Machine) -> Result<Capabilities, Failure> {
    let capabilities = Capabilities::read(machine).ok_or(Failure::Strange)?;
    let is_ready = || is_ready(machine, &capabilities);
    // Until then, nobody can write anything.
    wait(machine, TIME_TO_RESET, "wake up", is_ready)?;
    take_from_firmware(machine, &capabilities);
    silence(machine, &capabilities)?;
    if !capabilities.has_usual_pages(machine) {
        return Err(Failure::OtherPages);
    }
    Ok(capabilities)
}

/// The firmware can be using the keyboard until somebody says that the controller is his (section 4.22.1).
fn take_from_firmware(machine: &impl Machine, capabilities: &Capabilities) {
    const OF_FIRMWARE: u32 = 1 << 16;
    const OF_SYSTEM: u32 = 1 << 24;
    const PATIENCE: u64 = 1000 * MS;
    // Section 7.1.2: what calls the firmware, and what is cleared by writing it. The rest stays.
    const CALLS: u32 = 1 << 0 | 1 << 4 | 7 << 13;
    const REASONS: u32 = 7 << 29;
    let Some(place) = capabilities.legacy(machine) else { return };
    machine.write(place, machine.read(place) | OF_SYSTEM);
    let is_free = || machine.read(place) & OF_FIRMWARE == 0;
    if wait(machine, PATIENCE, "", is_free).is_err() {
        crate::log!("the firmware does not leave the controller: this takes it all the same");
        machine.write(place, machine.read(place) & !OF_FIRMWARE);
    }
    machine.write(place + 4, machine.read(place + 4) & !CALLS | REASONS);
}

fn is_ready(machine: &impl Machine, capabilities: &Capabilities) -> bool {
    machine.read(capabilities.operational + STATUS) & IS_NOT_READY == 0
}

/// Afterwards it does not use the memory any more. To stop is not enough for that: if it was waiting for a device,
/// what happens is not defined (section 5.4.1), and the one of QEMU still writes what that says.
pub fn silence(machine: &impl Machine, capabilities: &Capabilities) -> Result<(), Failure> {
    let [command, status] = [COMMAND, STATUS].map(|register| capabilities.operational + register);
    machine.write(command, machine.read(command) & !(RUN | INTERRUPTS));
    wait(machine, TIME_TO_STOP, "stop", || machine.read(status) & IS_HALTED != 0)?;
    machine.write(command, machine.read(command) | RESET);
    // Linux waits for this with those of Intel: they are not ready to answer before (`xhci_reset`, in
    // drivers/usb/host/xhci.c). The manual does not forbid it.
    machine.rest(MS);
    let has_started_again = || machine.read(command) & RESET == 0 && is_ready(machine, capabilities);
    wait(machine, TIME_TO_RESET, "reset", has_started_again)
}
