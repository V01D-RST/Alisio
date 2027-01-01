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

//! From the keys to what somebody wants to type.

use super::spanish::{Accent, Modifiers, Symbol, symbol};
use crate::keyboard::{Change, Key, Lights};

/// What a key does with the line that somebody is typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typed {
    Character(char),
    /// An accent that could not go over that letter: both of them are there.
    Both(char, char),
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
}

/// The hands of somebody on a keyboard.
#[derive(Debug)]
pub struct Hands {
    /// One bit for each key.
    down: [u64; 4],
    pub lights: Lights,
    accent: Option<Accent>,
}

impl Default for Hands {
    /// The numbers at the right are more useful than the arrows, which are also in other keys.
    fn default() -> Self {
        Self { down: [0; 4], lights: Lights { caps: false, num: true }, accent: None }
    }
}

impl Hands {
    pub fn change(&mut self, Change { key, is_down }: Change) -> Option<Typed> {
        if key == Key::LOST {
            self.release_all();
            return None;
        }
        let was_down = self.is_down(key);
        let bit = 1 << (key.0 % 64);
        let place = &mut self.down[usize::from(key.0 / 64)];
        if !is_down {
            *place &= !bit;
            return None;
        }
        *place |= bit;
        match key {
            // The keyboard repeats them while they are down.
            Key::CAPS_LOCK if !was_down => self.lights.caps = !self.lights.caps,
            Key::NUM_LOCK if !was_down => self.lights.num = !self.lights.num,
            _ => return self.press(key),
        }
        None
    }

    /// Nobody knows which are down any more.
    pub fn release_all(&mut self) {
        self.down = [0; 4];
    }

    fn is_down(&self, key: Key) -> bool {
        self.down[usize::from(key.0 / 64)] >> (key.0 % 64) & 1 != 0
    }

    fn press(&mut self, key: Key) -> Option<Typed> {
        let is_any_down = |keys: [Key; 2]| keys.into_iter().any(|key| self.is_down(key));
        let shift = is_any_down([Key::LEFT_SHIFT, Key::RIGHT_SHIFT]);
        let control = is_any_down([Key::LEFT_CONTROL, Key::RIGHT_CONTROL]);
        let alt = self.is_down(Key::LEFT_ALT);
        let alt_gr = self.is_down(Key::RIGHT_ALT) || control && alt;
        // Together with these, a key is an order for somebody else.
        if (control || alt) && !alt_gr || is_any_down([Key::LEFT_GUI, Key::RIGHT_GUI]) {
            return None;
        }
        if let Some(done) = self.edit(key) {
            self.accent = None;
            return Some(done);
        }
        let modifiers = Modifiers { shift, alt_gr, caps_lock: self.lights.caps };
        let symbol = self.of_numbers(key).map_or_else(|| symbol(key, modifiers), Symbol::Character);
        let accent = match symbol {
            Symbol::Nothing => return None,
            _ => self.accent.take(),
        };
        match (accent, symbol) {
            (None, Symbol::Accent(accent)) => {
                self.accent = Some(accent);
                None
            }
            (None, Symbol::Character(character)) => Some(Typed::Character(character)),
            // To have the accent by itself.
            (Some(Accent(accent)), Symbol::Character(' ')) => Some(Typed::Character(accent)),
            (Some(accent), Symbol::Character(letter)) => Some(match accent.over(letter) {
                Some(both) => Typed::Character(both),
                None => Typed::Both(accent.0, letter),
            }),
            (Some(Accent(first)), Symbol::Accent(Accent(second))) => Some(Typed::Both(first, second)),
            (_, Symbol::Nothing) => None,
        }
    }

    fn edit(&self, key: Key) -> Option<Typed> {
        // Those with numbers have the same as others if Num Lock is off.
        const PAD: [(Key, Key); 5] = [
            (Key(0x59), Key::END),
            (Key(0x5c), Key::LEFT),
            (Key(0x5e), Key::RIGHT),
            (Key(0x5f), Key::HOME),
            (Key(0x63), Key::DELETE),
        ];
        let same = PAD.iter().find(|(pad, _)| *pad == key && !self.lights.num);
        match same.map_or(key, |(_, other)| *other) {
            Key::ENTER | Key::PAD_ENTER => Some(Typed::Enter),
            Key::BACKSPACE => Some(Typed::Backspace),
            Key::DELETE => Some(Typed::Delete),
            Key::LEFT => Some(Typed::Left),
            Key::RIGHT => Some(Typed::Right),
            Key::HOME => Some(Typed::Home),
            Key::END => Some(Typed::End),
            _ => None,
        }
    }

    /// The keys at the right.
    fn of_numbers(&self, key: Key) -> Option<char> {
        const SIGNS: &[u8] = b"/*-+";
        const NUMBERS: &[u8] = b"1234567890.";
        match key.0 {
            usage @ 0x54..=0x57 => Some(SIGNS[usize::from(usage - 0x54)].into()),
            usage @ 0x59..=0x63 if self.lights.num => Some(NUMBERS[usize::from(usage - 0x59)].into()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: Key = Key(0x11);
    const E: Key = Key(0x08);
    const ACUTE: Key = Key(0x34);
    const TWO: Key = Key(0x1f);
    const FOUR: Key = Key(0x21);
    const PAD_FOUR: Key = Key(0x5c);

    /// Each one goes up when `then` ends.
    fn with(hands: &mut Hands, keys: &[Key], then: &[Key]) -> Vec<Typed> {
        let change = |hands: &mut Hands, key: Key, is_down| hands.change(Change { key, is_down });
        let mut typed: Vec<_> = keys.iter().filter_map(|key| change(hands, *key, true)).collect();
        for key in then {
            typed.extend(change(hands, *key, true));
            typed.extend(change(hands, *key, false));
        }
        typed.extend(keys.iter().filter_map(|key| change(hands, *key, false)));
        typed
    }

    fn characters(text: &str) -> Vec<Typed> {
        text.chars().map(Typed::Character).collect()
    }

    #[test]
    fn shift_and_alt_gr_are_only_while_they_are_down() {
        let hands = &mut Hands::default();
        for shift in [Key::LEFT_SHIFT, Key::RIGHT_SHIFT] {
            assert_eq!(with(hands, &[shift], &[N, TWO]), characters("N\""));
            assert_eq!(with(hands, &[], &[N, TWO]), characters("n2"));
        }
        for alt_gr in [&[Key::RIGHT_ALT][..], &[Key::LEFT_CONTROL, Key::LEFT_ALT]] {
            assert_eq!(with(hands, alt_gr, &[TWO, E, N]), characters("@€"));
        }
        for others in [Key::LEFT_CONTROL, Key::RIGHT_CONTROL, Key::LEFT_ALT, Key::LEFT_GUI, Key::RIGHT_GUI] {
            assert_eq!(with(hands, &[others], &[N, TWO, Key::ENTER]), [], "it is for somebody else");
        }
        // With both of them down, one goes up.
        hands.change(Change { key: Key::LEFT_SHIFT, is_down: true });
        assert_eq!(with(hands, &[Key::RIGHT_SHIFT], &[N]), characters("N"));
        assert_eq!(with(hands, &[], &[N]), characters("N"));
        hands.release_all();
        assert_eq!(with(hands, &[], &[N]), characters("n"));
        hands.change(Change { key: Key::LEFT_SHIFT, is_down: true });
        assert_eq!(hands.change(Change { key: Key::LOST, is_down: true }), None);
        assert_eq!(with(hands, &[], &[N]), characters("n"), "nobody knows if it is still down");
    }

    #[test]
    fn a_key_that_stays_down_is_repeated_but_caps_lock_is_not() {
        let hands = &mut Hands::default();
        assert_eq!(with(hands, &[N, N, N], &[]), characters("nnn"));
        assert_eq!(with(hands, &[Key::CAPS_LOCK; 5], &[]), []);
        assert_eq!(hands.lights, Lights { caps: true, num: true });
        assert_eq!(with(hands, &[], &[N, TWO]), characters("N2"));
        assert_eq!(with(hands, &[Key::LEFT_SHIFT], &[N]), characters("n"));
        assert_eq!(with(hands, &[Key::CAPS_LOCK], &[N]), characters("n"));
        assert!(!hands.lights.caps);
    }

    #[test]
    fn an_accent_waits_for_its_letter() {
        let hands = &mut Hands::default();
        assert_eq!(with(hands, &[], &[ACUTE]), []);
        assert_eq!(with(hands, &[], &[E, E]), characters("ée"));
        with(hands, &[Key::LEFT_SHIFT], &[ACUTE]);
        // The Shift of the letter is not the letter.
        assert_eq!(with(hands, &[Key::LEFT_SHIFT], &[Key(0x18)]), characters("Ü"));
        with(hands, &[Key::RIGHT_ALT], &[FOUR]);
        assert_eq!(with(hands, &[], &[N]), characters("ñ"));
        assert_eq!(with(hands, &[], &[ACUTE, Key::SPACE, Key::SPACE]), characters("´ "));
        assert_eq!(with(hands, &[], &[ACUTE, N, N]), [Typed::Both('´', 'n'), Typed::Character('n')]);
        assert_eq!(with(hands, &[], &[ACUTE, ACUTE, E]), [Typed::Both('´', '´'), Typed::Character('e')]);
        assert_eq!(with(hands, &[], &[ACUTE, Key::BACKSPACE, E]), [Typed::Backspace, Typed::Character('e')]);
    }

    #[test]
    fn the_numbers_at_the_right_can_be_arrows() {
        let hands = &mut Hands::default();
        let keys: Vec<Key> = (0x54..=0x63).map(Key).collect();
        let mut expected = characters("/*-+?1234567890.");
        expected[4] = Typed::Enter;
        assert_eq!(with(hands, &[], &keys), expected);
        assert_eq!(with(hands, &[Key::NUM_LOCK], &[]), []);
        assert!(!hands.lights.num);
        let [enter, end] = [Typed::Enter, Typed::End];
        let mut expected = characters("/*-+");
        expected.extend([enter, end, Typed::Left, Typed::Right, Typed::Home, Typed::Delete]);
        assert_eq!(with(hands, &[], &keys), expected);
        assert_eq!(with(hands, &[Key::NUM_LOCK], &[PAD_FOUR]), characters("4"));
    }

    #[test]
    fn the_others_change_the_line() {
        let hands = &mut Hands::default();
        let keys = [Key::BACKSPACE, Key::DELETE, Key::LEFT, Key::RIGHT, Key::HOME, Key::END, Key::ENTER];
        let expected = [
            Typed::Backspace,
            Typed::Delete,
            Typed::Left,
            Typed::Right,
            Typed::Home,
            Typed::End,
            Typed::Enter,
        ];
        assert_eq!(with(hands, &[], &keys), expected);
        assert_eq!(with(hands, &[Key::LEFT_SHIFT], &keys), expected);
        assert_eq!(with(hands, &[], &[Key(0x29), Key(0x3a), Key(0x52), Key(0xff)]), [], "Esc, F1, up");
    }
}
