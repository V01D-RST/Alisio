//! Texts that are written little by little, without asking for memory.

use core::fmt;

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

impl<const SIZE: usize> fmt::Write for Text<SIZE> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let fits = text.floor_char_boundary(SIZE - self.len);
        self.bytes[self.len..self.len + fits].copy_from_slice(&text.as_bytes()[..fits]);
        self.len += fits;
        if fits == text.len() { Ok(()) } else { Err(fmt::Error) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::fmt::Write;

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
}
