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

//! What the keyboard sends for each key: the scan code set 1, which is that of the first PCs. Any other is
//! translated by the controller.
//!
//! From the "Keyboard Scan Code Specification" of Microsoft, revision 1.3a, appendix A. The number of each key
//! in the PC AT, which is also in the HID Usage Tables, says which one it is there.

use super::{Change, Key};

/// Position: the code of a key when it goes down. The key 29 of a keyboard of the United States and the 42 of
/// the others have the same one.
const PLAIN: [u8; 0x59] = [
    0x00, 0x29, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e, 0x2a,
    0x2b, // 00
    0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30, 0x28, 0xe0, 0x04,
    0x16, // 10
    0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34, 0x35, 0xe1, 0x32, 0x1d, 0x1b, 0x06,
    0x19, // 20
    0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0xe5, 0x55, 0xe2, 0x2c, 0x39, 0x3a, 0x3b, 0x3c, 0x3d,
    0x3e, // 30
    0x3f, 0x40, 0x41, 0x42, 0x43, 0x53, 0x47, 0x5f, 0x60, 0x61, 0x56, 0x5c, 0x5d, 0x5e, 0x57,
    0x59, // 40
    0x5a, 0x5b, 0x62, 0x63, 0x46, 0x00, 0x64, 0x44, 0x45, // 50
];

/// The same for those that send [`EXTENDED`] before. The keyboard also sends there the code of a Shift that
/// nobody has touched, for programs that only knew the first keyboards (note 1): that is none of these.
const LATER: [(u8, u8); 19] = [
    (0x1c, 0x58),
    (0x1d, 0xe4),
    (0x35, 0x54),
    (0x37, 0x46),
    (0x38, 0xe6),
    (0x46, 0x48),
    (0x47, 0x4a),
    (0x48, 0x52),
    (0x49, 0x4b),
    (0x4b, 0x50),
    (0x4d, 0x4f),
    (0x4f, 0x4d),
    (0x50, 0x51),
    (0x51, 0x4e),
    (0x52, 0x49),
    (0x53, 0x4c),
    (0x5b, 0xe3),
    (0x5c, 0xe7),
    (0x5d, 0x65),
];

const EXTENDED: u8 = 0xe0;
/// Two more come: it is only for the Pause key (note 5).
const PAUSE: u8 = 0xe1;
/// In a code, when the key goes up.
const UP: u8 = 0x80;
/// The keyboard has more to say than what it can remember, or what came was not right.
const LOST: [u8; 2] = [0x00, 0xff];

#[derive(Debug, Default)]
pub struct Decoder(Before);

/// What has come of a key that sends several codes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Before {
    #[default]
    Nothing,
    Extended,
    Pause,
    PauseAndOne,
}

impl Decoder {
    /// The next one that the keyboard sends. Gives what has happened, if it is something that can be known.
    pub fn add(&mut self, code: u8) -> Option<Change> {
        let before = core::mem::take(&mut self.0);
        if LOST.contains(&code) {
            return Some(Change { key: Key::LOST, is_down: true });
        }
        match (code, before) {
            (EXTENDED, _) => self.0 = Before::Extended,
            (PAUSE, _) => self.0 = Before::Pause,
            (_, Before::Pause) => self.0 = Before::PauseAndOne,
            _ => {
                let number = code & !UP;
                let usage = match before {
                    // What the keyboard answers to its orders is not there.
                    Before::Nothing => PLAIN.get(usize::from(number)).copied(),
                    Before::Extended => LATER.iter().find(|(code, _)| *code == number).map(|(_, key)| *key),
                    // Its codes are those that Ctrl and Num Lock have together.
                    _ => (number == 0x45).then_some(0x48),
                };
                let key = usage.filter(|usage| *usage != 0).map(Key)?;
                return Some(Change { key, is_down: code & UP == 0 });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(codes: &[u8]) -> Vec<(u8, bool)> {
        let mut decoder = Decoder::default();
        codes.iter().filter_map(|code| decoder.add(*code)).map(|c| (c.key.0, c.is_down)).collect()
    }

    #[test]
    fn each_key_goes_down_and_up() {
        for (codes, usage) in [
            (&[0x1e][..], 0x04), // A
            (&[0x02], 0x1e),     // 1
            (&[0x27], 0x33),     // the one of ñ
            (&[0x2b], 0x32),     // the one of ç
            (&[0x56], 0x64),     // the one of <
            (&[0x58], 0x45),     // F12
            (&[0x48], 0x60),     // 8 of the numbers
            (&[0xe0, 0x48], 0x52),
            (&[0x38], 0xe2), // Alt
            (&[0xe0, 0x38], 0xe6),
            (&[0xe0, 0x5d], 0x65),
        ] {
            assert_eq!(all(codes), [(usage, true)], "{codes:x?}");
            let mut up = codes.to_vec();
            *up.last_mut().unwrap() |= UP;
            assert_eq!(all(&up), [(usage, false)], "{up:x?}");
        }
    }

    #[test]
    fn no_two_codes_are_the_same_key() {
        let mut usages: Vec<u8> = PLAIN.iter().chain(LATER.iter().map(|(_, key)| key)).copied().collect();
        usages.retain(|usage| *usage != 0);
        usages.sort();
        // Print Screen has another one with Alt, as Pause with Ctrl, which is not in these tables.
        usages.retain({
            let mut before = 0;
            move |usage| core::mem::replace(&mut before, *usage) == *usage
        });
        assert_eq!(usages, [0x46]);
    }

    /// In the example of the note 1, both Shift are down while Insert is pressed.
    #[test]
    fn a_shift_that_nobody_has_touched_is_nothing() {
        const LEFT: u8 = 0xe1;
        const RIGHT: u8 = 0xe5;
        const INSERT: u8 = 0x49;
        let codes =
            [0x2a, 0x36, 0xe0, 0xaa, 0xe0, 0xb6, 0xe0, 0x52, 0xe0, 0xd2, 0xe0, 0x36, 0xe0, 0x2a, 0xb6, 0xaa];
        let down_and_up = |key| [(key, true), (key, false)];
        let [[left, not_left], [right, not_right]] = [LEFT, RIGHT].map(down_and_up);
        let [insert, not_insert] = down_and_up(INSERT);
        assert_eq!(all(&codes), [left, right, insert, not_insert, not_right, not_left]);
    }

    #[test]
    fn the_keys_with_many_codes_are_only_one() {
        assert_eq!(all(&[0xe1, 0x1d, 0x45, 0xe1, 0x9d, 0xc5]), [(0x48, true), (0x48, false)]);
        assert_eq!(all(&[0xe0, 0x46, 0xe0, 0xc6]), [(0x48, true), (0x48, false)]);
        assert_eq!(all(&[0xe0, 0x2a, 0xe0, 0x37, 0xe0, 0xb7, 0xe0, 0xaa]), [(0x46, true), (0x46, false)]);
        assert_eq!(all(&[0x54, 0xd4]), [(0x46, true), (0x46, false)]);
    }

    #[test]
    fn what_is_not_a_key_does_not_change_the_next_one() {
        let a = (0x04, true);
        for codes in [&[0xfa][..], &[0xfc], &[0xfe], &[0x55], &[0x7f], &[0xe0, 0x1e], &[0xe1, 0x1d, 0x1e]] {
            assert_eq!(all(&[codes, &[0x1e]].concat()), [a], "{codes:x?}");
        }
        for lost in LOST {
            assert_eq!(all(&[0xe0, lost, 0x1e]), [(1, true), a]);
        }
    }
}
