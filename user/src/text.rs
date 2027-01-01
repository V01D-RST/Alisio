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

//! Texts that are written little by little, without asking for memory.

use core::fmt::{self, Write};

/// A text of so many bytes at most. The rest is lost.
#[derive(Clone, Copy, Debug)]
pub struct Text<const SIZE: usize> {
    bytes: [u8; SIZE],
    len: usize,
}

impl<const SIZE: usize> Text<SIZE> {
    pub const EMPTY: Self = Self { bytes: [0; SIZE], len: 0 };

    pub fn of(content: impl fmt::Display) -> Self {
        let mut text = Self::EMPTY;
        // It only fails when it is full.
        _ = fmt::write(&mut text, format_args!("{content}"));
        text
    }

    pub fn as_str(&self) -> &str {
        str::from_utf8(&self.bytes[..self.len]).expect("it is only cut between characters")
    }
}

impl<const SIZE: usize> Write for Text<SIZE> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let fits = text.floor_char_boundary(SIZE - self.len);
        self.bytes[self.len..self.len + fits].copy_from_slice(&text.as_bytes()[..fits]);
        self.len += fits;
        if fits == text.len() { Ok(()) } else { Err(fmt::Error) }
    }
}

/// Writes to `out` in pieces of so many bytes at most, instead of a piece for each word. The last one waits for
/// [`Self::flush`]. What `out` does not want is lost.
#[derive(Debug)]
pub struct Pieces<const SIZE: usize, W> {
    text: Text<SIZE>,
    out: W,
}

impl<const SIZE: usize, W: Write> Pieces<SIZE, W> {
    pub fn new(out: W) -> Self {
        // Any character fits, so all the texts have an end.
        const { assert!(SIZE >= 4) };
        Self { text: Text::EMPTY, out }
    }

    pub fn say(&mut self, text: &str) {
        _ = self.write_str(text);
    }

    pub fn flush(&mut self) {
        if self.text.len > 0 {
            _ = self.out.write_str(self.text.as_str());
            self.text.len = 0;
        }
    }
}

impl<const SIZE: usize, W: Write> Write for Pieces<SIZE, W> {
    fn write_str(&mut self, mut text: &str) -> fmt::Result {
        loop {
            let before = self.text.len;
            if self.text.write_str(text).is_ok() {
                return Ok(());
            }
            text = &text[self.text.len - before..];
            self.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_that_is_too_long_is_cut_between_characters() {
        const SIZE: usize = 256;
        let mut text = Text::<SIZE>::EMPTY;
        write!(text, "{}", "a".repeat(SIZE - 1)).unwrap();
        assert!(write!(text, "ñandú").is_err());
        assert_eq!(text.as_str(), "a".repeat(SIZE - 1));
        write!(text, "b").unwrap();
        assert!(write!(text, "c").is_err());
        assert_eq!((text.as_str().len(), text.as_str().ends_with('b')), (SIZE, true));
    }

    #[test]
    fn a_long_text_goes_out_in_pieces_and_nothing_is_lost() {
        #[derive(Default)]
        struct Sent(Vec<String>);
        impl Write for Sent {
            fn write_str(&mut self, piece: &str) -> fmt::Result {
                self.0.push(piece.to_string());
                Err(fmt::Error)
            }
        }
        let send = |texts: &[&str]| {
            let mut pieces = Pieces::<8, _>::new(Sent::default());
            texts.iter().for_each(|text| pieces.say(text));
            pieces.flush();
            pieces.flush();
            pieces.out.0
        };
        assert_eq!(send(&["a", "", "b", "c"]), ["abc"], "one for all of them");
        assert_eq!(send(&[]), [""; 0]);
        assert_eq!(send(&["12345678"]), ["12345678"]);
        assert_eq!(send(&["1234567", "ñ", "9"]), ["1234567", "ñ9"], "no character is cut");
        assert_eq!(send(&["123", "456789ñ12345678901234"]), ["12345678", "9ñ12345", "67890123", "4"]);
    }
}
