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

//! What a USB keyboard sends when it has to be understood by any computer: the boot protocol of the "Device
//! Class Definition for Human Interface Devices (HID)", version 1.11, appendix B.1. Each report says which
//! keys are down.

use super::{Change, Key};

/// How long a report is.
pub const LEN: usize = 8;
/// How many keys fit in one, besides those of [`FIRST_MODIFIER`].
const MOST_KEYS: usize = 6;
/// The most that one can change: those keys, others in their place, and all the modifiers.
pub const MOST_CHANGES: usize = 2 * MOST_KEYS + 8;
/// They have a bit each one, in the order of their numbers: from the left Control to the right GUI.
const FIRST_MODIFIER: u8 = 0xe0;
/// Those before this one say that the keyboard does not know what is down (appendix F.3).
const FIRST_KEY: u8 = 0x04;

/// A keyboard with its keys, as they were in the last report. It does not repeat a key that stays down, so
/// that has to be done here.
#[derive(Debug, Default)]
pub struct Keyboard {
    modifiers: u8,
    keys: [u8; MOST_KEYS],
    /// The last one that went down, if it still is, and when it does it again.
    repeated: Option<(Key, u64)>,
}

/// The usual ones.
const FIRST_REPEAT: u64 = 500_000_000;
const NEXT_REPEAT: u64 = 33_000_000;

impl Keyboard {
    /// Tells what has changed, in an order that makes sense: what is typed while a modifier is down has to
    /// come after it, and in a report nothing says what was first. `now` is the instant.
    pub fn read(&mut self, report: &[u8], now: u64, mut tell: impl FnMut(Change)) {
        // More is for others that understand it (appendix B).
        let Some(&[modifiers, _, ref keys @ ..]) = report.first_chunk::<LEN>() else { return };
        for bit in (0..8).filter(|bit| (modifiers ^ self.modifiers) >> bit & 1 != 0) {
            tell(Change { key: Key(FIRST_MODIFIER + bit), is_down: modifiers >> bit & 1 != 0 });
        }
        self.modifiers = modifiers;
        if keys.iter().any(|key| (1..FIRST_KEY).contains(key)) {
            // The others are as they were, as far as anybody knows.
            return;
        }
        let before = self.keys;
        for (index, place) in self.keys.iter_mut().enumerate() {
            let is_key =
                |key: u8| (FIRST_KEY..FIRST_MODIFIER).contains(&key) && !keys[..index].contains(&key);
            *place = if is_key(keys[index]) { keys[index] } else { 0 };
        }
        let without = |keys: [u8; MOST_KEYS], others: [u8; MOST_KEYS]| {
            keys.into_iter().filter(move |key| *key != 0 && !others.contains(key)).map(Key)
        };
        for key in without(before, self.keys) {
            tell(Change { key, is_down: false });
            self.repeated.take_if(|(repeated, _)| *repeated == key);
        }
        for key in without(self.keys, before) {
            tell(Change { key, is_down: true });
            self.repeated = Some((key, now.saturating_add(FIRST_REPEAT)));
        }
    }

    /// When to call [`Self::repeat`].
    pub fn next_repeat(&self) -> u64 {
        self.repeated.map_or(u64::MAX, |(_, at)| at)
    }

    /// The key that goes down again, if it is time.
    pub fn repeat(&mut self, now: u64) -> Option<Change> {
        let (key, at) = self.repeated.as_mut().filter(|(_, at)| *at <= now)?;
        // If this comes late, it does not try to do those that it has missed.
        *at = now.saturating_add(NEXT_REPEAT);
        Some(Change { key: *key, is_down: true })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(keyboard: &mut Keyboard, now: u64, modifiers: u8, keys: &[u8]) -> Vec<(u8, bool)> {
        let mut report = [0; LEN];
        (report[0], report[1]) = (modifiers, 0x55);
        report[2..2 + keys.len()].copy_from_slice(keys);
        let mut changes = Vec::new();
        keyboard.read(&report, now, |Change { key, is_down }| changes.push((key.0, is_down)));
        assert!(changes.len() <= MOST_CHANGES);
        changes
    }

    #[test]
    fn a_report_says_which_keys_have_changed() {
        let mut keyboard = Keyboard::default();
        assert_eq!(all(&mut keyboard, 0, 0, &[]), []);
        assert_eq!(all(&mut keyboard, 0, 0, &[4]), [(4, true)]);
        assert_eq!(all(&mut keyboard, 0, 0, &[4]), []);
        assert_eq!(all(&mut keyboard, 0, 0, &[5, 4]), [(5, true)], "the order does not matter");
        assert_eq!(all(&mut keyboard, 0, 0, &[6, 0, 5]), [(4, false), (6, true)]);
        assert_eq!(all(&mut keyboard, 0, 0, &[6, 6, 5]), [], "it is only one");
        assert_eq!(all(&mut keyboard, 0, 0, &[]), [(6, false), (5, false)]);
        let most =
            [&[4, 5, 6, 7, 8, 9][..], &[10, 11, 12, 13, 14, 15]].map(|keys| all(&mut keyboard, 0, 0, keys));
        assert_eq!(most.map(|changes| changes.len()), [6, 12]);
        assert_eq!(all(&mut keyboard, 0, 0xff, &[4, 5, 6, 7, 8, 9]).len(), MOST_CHANGES);
    }

    #[test]
    fn modifiers_change_before_the_keys() {
        let mut keyboard = Keyboard::default();
        assert_eq!(all(&mut keyboard, 0, 0b10, &[4]), [(Key::LEFT_SHIFT.0, true), (4, true)]);
        let changes = [(Key::LEFT_SHIFT.0, false), (Key::RIGHT_ALT.0, true), (4, false), (5, true)];
        assert_eq!(all(&mut keyboard, 0, 1 << 6, &[5]), changes);
        // With another number, it is a mistake: they have their own place.
        assert_eq!(all(&mut keyboard, 0, 1 << 6, &[5, 0xe1, 0xff]), []);
    }

    #[test]
    fn when_the_keyboard_does_not_know_what_is_down_nothing_goes_up() {
        let mut keyboard = Keyboard::default();
        all(&mut keyboard, 0, 0, &[4, 5]);
        assert_eq!(all(&mut keyboard, 0, 1, &[1; 6]), [(Key::LEFT_CONTROL.0, true)]);
        assert_eq!(all(&mut keyboard, 0, 1, &[4, 5]), []);
        assert_eq!(all(&mut keyboard, 0, 1, &[4, 5, 3]), []);
        assert_eq!(all(&mut keyboard, 0, 0, &[5]), [(Key::LEFT_CONTROL.0, false), (4, false)]);
    }

    #[test]
    fn what_is_not_a_report_changes_nothing() {
        let mut keyboard = Keyboard::default();
        keyboard.read(&[0xff; LEN - 1], 0, |_| panic!("it is too short"));
        keyboard.read(&[], 0, |_| panic!("it is nothing"));
        let mut changes = 0;
        keyboard.read(&[1, 0, 4, 0, 0, 0, 0, 0, 7, 7], 0, |_| changes += 1);
        assert_eq!(changes, 2, "what comes after it is of others");
    }

    #[test]
    fn the_last_key_is_repeated_while_it_is_down() {
        const MS: u64 = 1_000_000;
        let mut keyboard = Keyboard::default();
        let again =
            |keyboard: &mut Keyboard, now| keyboard.repeat(now).map(|change| (change.key.0, change.is_down));
        all(&mut keyboard, 0, 2, &[]);
        assert_eq!(
            (keyboard.next_repeat(), again(&mut keyboard, 900 * MS)),
            (u64::MAX, None),
            "not a modifier"
        );
        all(&mut keyboard, 1000 * MS, 2, &[4]);
        all(&mut keyboard, 1400 * MS, 0, &[4]);
        assert_eq!(keyboard.next_repeat(), 1500 * MS, "the same report again says nothing new");
        assert_eq!(again(&mut keyboard, 1499 * MS), None);
        assert_eq!(again(&mut keyboard, 1500 * MS), Some((4, true)));
        assert_eq!(keyboard.next_repeat(), 1533 * MS);
        assert_eq!(again(&mut keyboard, 2000 * MS), Some((4, true)));
        assert_eq!(again(&mut keyboard, 2001 * MS), None, "it does not hurry to do those that it has missed");
        all(&mut keyboard, 2010 * MS, 0, &[4, 5]);
        assert_eq!(again(&mut keyboard, 2100 * MS), None);
        assert_eq!(again(&mut keyboard, 2510 * MS), Some((5, true)));
        all(&mut keyboard, 2520 * MS, 0, &[5]);
        assert_eq!(again(&mut keyboard, 2543 * MS), Some((5, true)), "the one that went up was another one");
        all(&mut keyboard, 2550 * MS, 0, &[]);
        assert_eq!((keyboard.next_repeat(), again(&mut keyboard, 9000 * MS)), (u64::MAX, None));
    }
}
