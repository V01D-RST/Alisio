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

//! What a driver can ask of the controller of the keyboard, which is also what the first PCs used for things
//! that have nothing to do with keyboards: some of its commands restart the computer.
//!
//! They are in the "Keyboard and Auxiliary Device Controller" part of the IBM Personal System/2 Hardware
//! Interface Technical Reference, Common Interfaces (84F9735, September 1991), "Controller Commands".

/// The controller has two ports. Each one is something else when it is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    /// What the keyboard says, and what it is told.
    Data,
    /// How the controller is, and what it has to do.
    Command,
}

impl Port {
    /// From how programs call them.
    pub fn from_index(index: u64) -> Option<Self> {
        [Self::Data, Self::Command].into_iter().nth(usize::try_from(index).ok()?)
    }

    pub fn number(self) -> u16 {
        match self {
            Self::Data => 0x60,
            Self::Command => 0x64,
        }
    }

    /// Whether a driver can write that there.
    ///
    /// Of the commands, only those about its two connectors: how it treats what arrives through them, and
    /// turning them on and off. Others change the lines that restart the CPU or hide a part of the memory
    /// from it, or set a password without which the keyboard does not answer.
    pub fn accepts(self, value: u8) -> bool {
        const READ_SETTINGS: u8 = 0x20;
        const WRITE_SETTINGS: u8 = 0x60;
        const MOUSE_OFF: u8 = 0xa7;
        const MOUSE_ON: u8 = 0xa8;
        const KEYBOARD_OFF: u8 = 0xad;
        const KEYBOARD_ON: u8 = 0xae;
        const ALL: [u8; 6] = [READ_SETTINGS, WRITE_SETTINGS, MOUSE_OFF, MOUSE_ON, KEYBOARD_OFF, KEYBOARD_ON];
        self == Self::Data || ALL.contains(&value)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[test]
    fn a_driver_can_only_change_what_is_about_the_connectors() {
        let accepted: Vec<_> = (0..=0xff).filter(|value| Port::Command.accepts(*value)).collect();
        assert_eq!(accepted, [0x20, 0x60, 0xa7, 0xa8, 0xad, 0xae]);
        assert!((0..=0xff).all(|value| Port::Data.accepts(value)));
    }

    #[test]
    fn there_are_two_ports() {
        let numbers = [0, 1, 2, u64::MAX].map(|index| Port::from_index(index).map(Port::number));
        assert_eq!(numbers, [Some(0x60), Some(0x64), None, None]);
    }
}
