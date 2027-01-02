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

//! Types as somebody would on a Spanish keyboard: QEMU only knows about keys, which it calls as in the
//! United States, and not about letters.
//!
//! The keys of each letter are written here again, apart from those of the console, so that a mistake there
//! is noticed.

/// What to press for a text, one after another, in the words of QEMU's `sendkey`. The keys without a letter
/// go between braces, with QEMU's name for them.
pub fn keys(text: &str) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        if let Some((name, after)) = rest.strip_prefix('{').and_then(|rest| rest.split_once('}')) {
            keys.push(name.into());
            rest = after;
            continue;
        }
        rest = &rest[character.len_utf8()..];
        keys.extend(keys_of(character).ok_or(format!("nobody knows how to type {character:?}"))?);
    }
    Ok(keys)
}

/// First the accent, if it has one.
fn keys_of(character: char) -> Option<Vec<String>> {
    const ACCENTS: [(&str, &str); 4] = [
        ("áéíóúÁÉÍÓÚ", "apostrophe"),
        ("àèìòùÀÈÌÒÙ", "bracket_left"),
        ("äëïöüÄËÏÖÜ", "shift-apostrophe"),
        ("âêîôûÂÊÎÔÛ", "shift-bracket_left"),
    ];
    for (letters, accent) in ACCENTS {
        if let Some(position) = letters.chars().position(|letter| letter == character) {
            let letter = "aeiouAEIOU".chars().nth(position)?;
            return Some(vec![accent.into(), key_of(letter)?]);
        }
    }
    key_of(character).map(|key| vec![key])
}

fn key_of(character: char) -> Option<String> {
    if character.is_ascii_lowercase() || character.is_ascii_digit() {
        return Some(character.into());
    }
    if character.is_ascii_uppercase() {
        return Some(format!("shift-{}", character.to_ascii_lowercase()));
    }
    /// The keys with other things: alone, with Shift and with AltGr.
    const KEYS: [(&str, &str); 22] = [
        ("spc", " "),
        ("grave_accent", "ºª\\"),
        ("1", "\0!|"),
        ("2", "\0\"@"),
        ("3", "\0·#"),
        ("4", "\0$"),
        ("5", "\0%€"),
        ("6", "\0&¬"),
        ("7", "\0/"),
        ("8", "\0("),
        ("9", "\0)"),
        ("0", "\0="),
        ("minus", "'?"),
        ("equal", "¡¿"),
        ("bracket_left", "\0\0["),
        ("bracket_right", "+*]"),
        ("semicolon", "ñÑ"),
        ("apostrophe", "\0\0{"),
        ("backslash", "çÇ}"),
        ("comma", ",;"),
        ("dot", ".:"),
        ("slash", "-_"),
    ];
    let less = [("less", "<>")];
    KEYS.iter().chain(&less).find_map(|(key, characters)| {
        let position = characters.chars().position(|other| other == character && other != '\0')?;
        Some(format!("{}{key}", ["", "shift-", "alt_r-"][position]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_letter_has_its_keys() {
        for (text, expected) in [
            ("a1Ñ", "a 1 shift-semicolon"),
            ("¿Sí?", "shift-equal shift-s apostrophe i shift-minus"),
            ("{ret}{alt_r-e}{", "ret alt_r-e alt_r-apostrophe"),
            ("pingüino <@>", "p i n g shift-apostrophe u i n o spc less alt_r-2 shift-less"),
        ] {
            assert_eq!(keys(text).unwrap().join(" "), expected);
        }
        assert!(keys("漢").is_err());
    }
}
