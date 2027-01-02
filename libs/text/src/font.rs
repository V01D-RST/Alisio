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

//! The font of the system, drawn for this project in `font.txt`.
//!
//! The file shows 16 characters per band, each 5 pixels wide and 9 high; the last two rows are for
//! descenders. First come those from space to DEL, which stands for anything else, and then those from
//! U+00A0 to U+00FF. Two of these look like others, so their places are for € and ….

pub const GLYPH_WIDTH: usize = 5;
pub const GLYPH_HEIGHT: usize = 9;

/// Shown instead of characters the font does not have.
pub const UNKNOWN: char = '\x7f';

/// Rows from top to bottom; the leftmost pixel is the highest of [`GLYPH_WIDTH`] bits.
pub type Glyph = [u8; GLYPH_HEIGHT];

const COUNT: usize = 2 * HALF;
/// How many there are before the second part.
const HALF: usize = 96;
const PER_BAND: usize = 16;

/// Those of the second part that are not where Unicode has them.
const MOVED: [(char, usize); 2] = [('€', HALF), ('…', HALF + 0xd)];
/// Those that look like another one.
const REPEATED: [(char, char); 2] = [('\u{a0}', ' '), ('\u{ad}', '-')];

static GLYPHS: [Glyph; COUNT] = parse(include_bytes!("font.txt"));

const fn parse(drawing: &[u8]) -> [Glyph; COUNT] {
    // One separator after each glyph; one empty line after each band.
    const LINE: usize = PER_BAND * (GLYPH_WIDTH + 1);
    const BAND: usize = GLYPH_HEIGHT * LINE + 1;
    assert!(drawing.len() == COUNT / PER_BAND * BAND - 1, "font.txt has the wrong size");
    let mut glyphs = [[0; GLYPH_HEIGHT]; COUNT];
    // `for` is not available at compile time.
    let mut i = 0;
    while i < COUNT * GLYPH_HEIGHT * GLYPH_WIDTH {
        let (index, row, x) =
            (i / (GLYPH_HEIGHT * GLYPH_WIDTH), i / GLYPH_WIDTH % GLYPH_HEIGHT, i % GLYPH_WIDTH);
        let start = index / PER_BAND * BAND + index % PER_BAND * (GLYPH_WIDTH + 1);
        glyphs[index][row] = glyphs[index][row] << 1
            | match drawing[start + row * LINE + x] {
                b'#' => 1,
                b'.' => 0,
                _ => panic!("font.txt has a misplaced character"),
            };
        i += 1;
    }
    glyphs
}

/// Where a character is in the file, if it is there.
fn index(character: char) -> Option<usize> {
    if let Some((_, same)) = REPEATED.iter().find(|(repeated, _)| *repeated == character) {
        return index(*same);
    }
    match character {
        ' '..='\x7f' => Some(character as usize - ' ' as usize),
        '\u{a1}'..='\u{ff}' => Some(HALF + character as usize - 0xa0),
        _ => MOVED.iter().find(|(moved, _)| *moved == character).map(|(_, index)| *index),
    }
}

pub fn glyph(character: char) -> &'static Glyph {
    &GLYPHS[index(character).unwrap_or(HALF - 1)]
}

/// Whether a character does not look like any other that is not there.
pub fn has(character: char) -> bool {
    index(character).is_some()
}

/// The character a glyph stands for.
pub fn character(glyph: &Glyph) -> Option<char> {
    let index = GLYPHS.iter().position(|g| g == glyph)?;
    if let Some((moved, _)) = MOVED.iter().find(|(_, place)| *place == index) {
        return Some(*moved);
    }
    let first = if index < HALF { b' ' as usize } else { 0xa0 - HALF };
    char::from_u32((first + index) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_match_their_drawing() {
        let expected = [0b01110, 0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0, 0];
        assert_eq!(glyph('A'), &expected);
        assert_eq!(glyph('_'), &[0, 0, 0, 0, 0, 0, 0, 0b11111, 0]);
        assert_eq!(glyph(' '), &[0; 9]);
        assert_eq!(glyph('ñ'), &[0b01101, 0b10110, 0, 0b11110, 0b10001, 0b10001, 0b10001, 0, 0]);
        assert_eq!(glyph('ÿ')[0], 0b01010);
        assert_eq!(glyph('€')[0], 0b00111);
        assert_eq!(glyph('…')[6], 0b10101);
    }

    #[test]
    fn every_character_can_be_told_from_the_others() {
        let all = (' '..=UNKNOWN).chain('\u{a1}'..='\u{ac}').chain('\u{ae}'..='\u{ff}').chain(['€', '…']);
        for c in all {
            assert_eq!((character(glyph(c)), has(c)), (Some(c), true));
        }
        // These are meant to look the same.
        assert_eq!((character(glyph('\u{a0}')), character(glyph('\u{ad}'))), (Some(' '), Some('-')));
        assert_eq!(character(&[0b10101; 9]), None);
    }

    #[test]
    fn characters_outside_the_font_have_a_visible_replacement() {
        for c in ['\n', '\0', '\u{80}', '\u{9f}', '\u{100}', '\u{1f600}'] {
            assert_eq!((glyph(c), has(c)), (glyph(UNKNOWN), false));
        }
        assert_ne!(glyph(UNKNOWN), glyph(' '));
    }
}
