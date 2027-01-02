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

//! What the keys have on the keyboards of Spain.

use crate::keyboard::Key;

/// Something that a key has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Symbol {
    Nothing,
    Character(char),
    /// It goes over the next letter.
    Accent(Accent),
}

/// The accent is there by itself, and then it is this character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Accent(pub char);

impl Accent {
    /// The letter with it, if there is one in this system.
    pub fn over(self, letter: char) -> Option<char> {
        const ALL: [(char, &str, &str); 5] = [
            ('´', "aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
            ('`', "aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
            ('¨', "aeiouyAEIOU", "äëïöüÿÄËÏÖÜ"),
            ('^', "aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
            ('~', "anoANO", "ãñõÃÑÕ"),
        ];
        let (_, letters, with) = ALL.iter().find(|(accent, ..)| *accent == self.0)?;
        let position = letters.chars().position(|other| other == letter)?;
        with.chars().nth(position)
    }
}

/// How the keys that change the others are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    /// Alt Gr, or Ctrl and Alt together.
    pub alt_gr: bool,
    pub caps_lock: bool,
}

/// Those that are not letters of the English alphabet: alone, with Shift and with Alt Gr. A `\0` is nothing.
const ROWS: [(Key, &str); 24] = [
    (Key::ONE, "1!|"),
    (Key(0x1f), "2\"@"),
    (Key(0x20), "3·#"),
    (Key(0x21), "4$~"),
    (Key(0x22), "5%€"),
    (Key(0x23), "6&¬"),
    (Key(0x24), "7/\0"),
    (Key(0x25), "8(\0"),
    (Key(0x26), "9)\0"),
    (Key(0x27), "0=\0"),
    (Key::SPACE, "  \0"),
    (Key(0x2d), "'?\0"),
    (Key(0x2e), "¡¿\0"),
    (Key(0x2f), "`^["),
    (Key(0x30), "+*]"),
    (Key(0x31), "çÇ}"),
    (Key(0x32), "çÇ}"),
    (Key(0x33), "ñÑ\0"),
    (Key(0x34), "´¨{"),
    (Key(0x35), "ºª\\"),
    (Key(0x36), ",;\0"),
    (Key(0x37), ".:\0"),
    (Key(0x38), "-_\0"),
    (Key(0x64), "<>\0"),
];

/// Those that are not alone on their key.
const ACCENTS: [(Key, &str); 3] = [(Key(0x21), "~"), (Key(0x2f), "`^"), (Key(0x34), "´¨")];

pub fn symbol(key: Key, modifiers: Modifiers) -> Symbol {
    let Modifiers { shift, alt_gr, caps_lock } = modifiers;
    let character = match key {
        Key(usage @ 0x04..=0x1d) => {
            let letter = char::from(b'a' + usage - Key::A.0);
            match (alt_gr, letter) {
                (true, 'e') => '€',
                (true, _) => return Symbol::Nothing,
                (false, _) if shift != caps_lock => letter.to_ascii_uppercase(),
                (false, _) => letter,
            }
        }
        _ => {
            let Some((_, row)) = ROWS.iter().find(|(other, _)| *other == key) else { return Symbol::Nothing };
            let is_letter = row.starts_with(['ñ', 'ç']);
            let column = if alt_gr { 2 } else { usize::from(shift != (caps_lock && is_letter)) };
            row.chars().nth(column).unwrap_or('\0')
        }
    };
    let is_accent = |(other, accents): &(Key, &str)| *other == key && accents.contains(character);
    match character {
        '\0' => Symbol::Nothing,
        _ if ACCENTS.iter().any(is_accent) => Symbol::Accent(Accent(character)),
        _ => Symbol::Character(character),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Modifiers = Modifiers { shift: false, alt_gr: false, caps_lock: false };
    const SHIFT: Modifiers = Modifiers { shift: true, ..PLAIN };
    const ALT_GR: Modifiers = Modifiers { alt_gr: true, ..PLAIN };
    const CAPS: Modifiers = Modifiers { caps_lock: true, ..PLAIN };
    const CAPS_AND_SHIFT: Modifiers = Modifiers { shift: true, ..CAPS };

    /// The keys with letters, from left to right and from top to bottom, as those of the first PCs.
    const KEYS: [&[u8]; 4] = [
        &[0x35, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e],
        &[0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30],
        &[0x04, 0x16, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34, 0x32],
        &[0x64, 0x1d, 0x1b, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38],
    ];

    fn rows(modifiers: Modifiers) -> [String; 4] {
        let character = |usage: &u8| match symbol(Key(*usage), modifiers) {
            Symbol::Nothing => ' ',
            Symbol::Character(character) => character,
            Symbol::Accent(Accent(accent)) => accent,
        };
        KEYS.map(|keys| keys.iter().map(character).collect())
    }

    #[test]
    fn each_key_has_what_is_written_on_it() {
        assert_eq!(rows(PLAIN), ["º1234567890'¡", "qwertyuiop`+", "asdfghjklñ´ç", "<zxcvbnm,.-"]);
        assert_eq!(rows(SHIFT), ["ª!\"·$%&/()=?¿", "QWERTYUIOP^*", "ASDFGHJKLÑ¨Ç", ">ZXCVBNM;:_"]);
        assert_eq!(rows(ALT_GR), ["\\|@#~€¬      ", "  €       []", "          {}", "           "]);
        assert_eq!(rows(CAPS), ["º1234567890'¡", "QWERTYUIOP`+", "ASDFGHJKLÑ´Ç", "<ZXCVBNM,.-"]);
        assert_eq!(rows(CAPS_AND_SHIFT), ["ª!\"·$%&/()=?¿", "qwertyuiop^*", "asdfghjklñ¨ç", ">zxcvbnm;:_"]);
        assert_eq!(symbol(Key::SPACE, SHIFT), Symbol::Character(' '));
        assert_eq!(symbol(Key::ENTER, PLAIN), Symbol::Nothing);
    }

    #[test]
    fn only_the_accents_wait_for_a_letter() {
        let mut accents = String::new();
        for modifiers in [PLAIN, SHIFT, ALT_GR] {
            let all = KEYS.iter().copied().flatten().map(|usage| symbol(Key(*usage), modifiers));
            accents.extend(all.filter_map(|symbol| match symbol {
                Symbol::Accent(accent) => Some(accent.0),
                _ => None,
            }));
        }
        assert_eq!(accents, "`´^¨~");
    }

    #[test]
    fn an_accent_goes_over_the_letters_that_can_have_it() {
        for (accent, letters, expected) in [
            ('´', "aeiouAEIOU", "áéíóúÁÉÍÓÚ"),
            ('`', "aO", "àÒ"),
            ('¨', "uU", "üÜ"),
            ('^', "eI", "êÎ"),
            ('~', "nNao", "ñÑãõ"),
        ] {
            let with: String = letters.chars().filter_map(|letter| Accent(accent).over(letter)).collect();
            assert_eq!(with, expected);
        }
        assert_eq!(Accent('´').over('x'), None);
        assert_eq!(Accent('~').over('e'), None);
        assert_eq!(Accent('x').over('a'), None);
    }

    /// Nobody could read what they type.
    #[test]
    fn all_of_it_can_be_shown() {
        let accents = "´`¨^~".chars();
        let letters = "aeiounyAEIOUNY".chars();
        let with = accents.flat_map(|accent| letters.clone().filter_map(move |l| Accent(accent).over(l)));
        let all = [PLAIN, SHIFT, ALT_GR].map(rows).concat().concat();
        let missing: String = with.chain(all.chars()).filter(|c| !alisio_text::font::has(*c)).collect();
        assert_eq!(missing, "");
    }
}
