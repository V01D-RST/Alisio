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

//! Keys, and how to get them from the keyboard that has been in PCs since the first ones, and from those of USB.
//! Which letter each one is depends on the country, and that is for the console.

pub mod boot;
pub mod codes;
pub mod controller;
pub mod driver;
pub mod usb;

/// One of the keys of a keyboard, as USB numbers them, so that it does not matter where it is connected: the
/// usages of the page 07h of the HID Usage Tables 1.5, section 10. They have the names of the keys of the
/// United States, although others have something else there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Key(pub u8);

impl Key {
    /// It is not a key: the keyboard does not know what is pressed, so it is as if nothing was
    /// (`ErrorRollOver`).
    pub const LOST: Self = Self(0x01);
    pub const A: Self = Self(0x04);
    pub const Z: Self = Self(0x1d);
    pub const ONE: Self = Self(0x1e);
    pub const ENTER: Self = Self(0x28);
    pub const BACKSPACE: Self = Self(0x2a);
    pub const SPACE: Self = Self(0x2c);
    pub const CAPS_LOCK: Self = Self(0x39);
    pub const HOME: Self = Self(0x4a);
    pub const DELETE: Self = Self(0x4c);
    pub const END: Self = Self(0x4d);
    pub const RIGHT: Self = Self(0x4f);
    pub const LEFT: Self = Self(0x50);
    pub const NUM_LOCK: Self = Self(0x53);
    pub const PAD_ENTER: Self = Self(0x58);
    pub const LEFT_CONTROL: Self = Self(0xe0);
    pub const LEFT_SHIFT: Self = Self(0xe1);
    pub const LEFT_ALT: Self = Self(0xe2);
    pub const LEFT_GUI: Self = Self(0xe3);
    pub const RIGHT_CONTROL: Self = Self(0xe4);
    pub const RIGHT_SHIFT: Self = Self(0xe5);
    pub const RIGHT_ALT: Self = Self(0xe6);
    pub const RIGHT_GUI: Self = Self(0xe7);
}

/// A key goes down or up. While it is down, it can go down again many times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub key: Key,
    pub is_down: bool,
}

/// The lights that say what the keyboard is going to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lights {
    pub caps: bool,
    pub num: bool,
}

impl Lights {
    pub fn to_byte(self) -> u8 {
        u8::from(self.num) | u8::from(self.caps) << 1
    }

    pub fn from_byte(byte: u8) -> Self {
        Self { num: byte & 1 != 0, caps: byte & 2 != 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lights_are_the_same_at_the_other_side() {
        let all = [(false, false), (false, true), (true, false), (true, true)];
        let bytes = all.map(|(caps, num)| {
            let lights = Lights { caps, num };
            assert_eq!(Lights::from_byte(lights.to_byte()), lights);
            lights.to_byte()
        });
        assert_eq!(bytes, [0, 1, 2, 3]);
    }
}
