//! The kernel's own bitmap font, drawn for this project in `font.txt`.
//!
//! The file shows the 96 characters from space to DEL, 16 per band, each 5 pixels wide
//! and 9 high; the last two rows are for descenders. DEL stands for anything else.

pub const GLYPH_WIDTH: usize = 5;
pub const GLYPH_HEIGHT: usize = 9;

/// Shown instead of characters the font does not have.
pub const UNKNOWN: char = '\x7f';

/// Rows from top to bottom; the leftmost pixel is the highest of [`GLYPH_WIDTH`] bits.
pub type Glyph = [u8; GLYPH_HEIGHT];

const FIRST: char = ' ';
const COUNT: usize = 96;
const PER_BAND: usize = 16;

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

pub fn glyph(character: char) -> &'static Glyph {
    let index = (character as usize).wrapping_sub(FIRST as usize);
    GLYPHS.get(index).unwrap_or(&GLYPHS[COUNT - 1])
}

/// The character a glyph stands for.
pub fn character(glyph: &Glyph) -> Option<char> {
    let index = GLYPHS.iter().position(|g| g == glyph)?;
    Some(char::from(FIRST as u8 + index as u8))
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
    }

    #[test]
    fn every_character_can_be_told_from_the_others() {
        for c in ' '..=UNKNOWN {
            assert_eq!(character(glyph(c)), Some(c));
        }
        assert_eq!(character(&[0b10101; 9]), None);
    }

    #[test]
    fn characters_outside_the_font_have_a_visible_replacement() {
        for c in ['\n', '\0', 'ñ', '\u{1f600}'] {
            assert_eq!(glyph(c), glyph(UNKNOWN));
        }
        assert_ne!(glyph(UNKNOWN), glyph(' '));
    }
}
