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

//! What runs in this system: see [`crate::manager`].

use alisio_abi::program::built_in;

use crate::birth::LOG_SERVICE;
use crate::console::{CONSOLE, KEYBOARD, USB_KEYBOARD};
use crate::devices::Which;
use crate::log::follow::LOG_SAVER;
use crate::manager::table::{Entry, Kind};
use crate::names::Name;
use crate::programs::Limits;

/// Where somebody asks for what they want.
pub const SHELL: Name = Name::new("shell");
/// Who takes care of a USB controller. Nobody uses this name: who drives what it finds gets a door of its own.
const USB: Name = Name::new("usb");
/// Who takes care of a disk on USB. As with the last one, its partitions have doors of their own.
const USB_STORAGE: Name = Name::new("usb-storage");
/// The code of those that are as this program expects (xHCI, section 5.2.2).
const USB_CONTROLLER: Which = Which::Class(0x0c_0330);
/// The keyboards that any firmware understands (HID 1.11, sections 4.1 to 4.3).
const SIMPLE_KEYBOARD: Which = Which::Interface(0x03_0101);
/// The disks that are as this program expects: see [`crate::storage`].
const USB_DISK: Which = Which::Interface(0x08_0650);

pub const TABLE: &[Entry] = &[
    Entry { writes_log: true, ..Entry::service(LOG_SERVICE, "log", &[]) },
    Entry {
        drives: Some(Which::Model { vendor: built_in::VENDOR, model: built_in::SCREEN }),
        ..Entry::service(CONSOLE, "console", &[LOG_SERVICE])
    },
    Entry {
        drives: Some(Which::Model { vendor: built_in::VENDOR, model: built_in::KEYBOARD }),
        ..Entry::service(KEYBOARD, "keyboard", &[LOG_SERVICE, CONSOLE])
    },
    Entry { finds_devices: true, drives: Some(USB_CONTROLLER), ..Entry::service(USB, "usb", &[LOG_SERVICE]) },
    Entry {
        drives: Some(SIMPLE_KEYBOARD),
        ..Entry::service(USB_KEYBOARD, "usb-keyboard", &[LOG_SERVICE, CONSOLE])
    },
    Entry {
        finds_devices: true,
        drives: Some(USB_DISK),
        ..Entry::service(USB_STORAGE, "usb-storage", &[LOG_SERVICE])
    },
    // The only one that can write in a disk, and only there.
    Entry { drives: Some(Which::BootPartition), ..Entry::service(LOG_SAVER, "log-saver", &[LOG_SERVICE]) },
    Entry {
        kind: Kind::Session,
        starts_programs: true,
        asks_init: true,
        // What it starts counts too.
        limits: Limits { memory: 128 << 20, threads: 250 },
        ..Entry::service(SHELL, "shell", &[LOG_SERVICE, CONSOLE])
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::table::check;

    #[test]
    fn nobody_depends_on_itself_and_there_are_no_other_mistakes() {
        assert_eq!(check(TABLE), Ok(()));
    }
}
